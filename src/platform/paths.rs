//! Home / runtime / state directory and IPC-endpoint path resolution
//! (PRD #42 M1, lifted from `config.rs`).
//!
//! The Unix branch resolves `$HOME`, `$XDG_RUNTIME_DIR`, `$XDG_CONFIG_HOME`,
//! the per-uid temp-dir socket fallback ([`fallback_endpoint_dir`], moved into
//! an owner-only directory by issue #1121), and `getuid(2)` namespacing. The
//! `$XDG_RUNTIME_DIR` spellings are byte-for-byte what they have always been.
//! The Windows branch resolves
//! `%USERPROFILE%`/`%LOCALAPPDATA%`/`%APPDATA%` via the `dirs` crate and returns
//! named-pipe endpoint strings (`\\.\pipe\dot-agent-deck-{user}-…`, where
//! `{user}` is the current user's SID — see [`endpoint_user_suffix`]). The
//! `DOT_AGENT_DECK_*` env overrides stay authoritative on both platforms:
//! every resolver checks its override before consulting any platform default.
//!
//! Note: only the **path computation** lives here. The socket binding / I/O
//! that consumes these paths stays in `daemon*`/`hook`/`ui` until M2 abstracts
//! the transport, and the two pieces of endpoint I/O issue #1121 added —
//! creating the fallback directory and probing the legacy spelling for a
//! daemon from an older build — live in [`crate::endpoint_resolve`] for the
//! same reason.

use std::path::{Path, PathBuf};

/// Home directory used to anchor config/state/cache paths.
///
/// Unix: `$HOME`, falling back to `/` (matches the historical
/// `config::dirs_home`). Windows: `%USERPROFILE%`, falling back to `C:\`.
pub fn home_dir() -> PathBuf {
    #[cfg(unix)]
    {
        std::env::var("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("/"))
    }
    #[cfg(windows)]
    {
        // `dirs::home_dir()` resolves `%USERPROFILE%` (via the known-folder API
        // — more robust than reading the env var directly).
        dirs::home_dir().unwrap_or_else(|| PathBuf::from(r"C:\"))
    }
}

/// Home directory anchor for the **third-party tool config** writers —
/// `hooks_manage`'s `~/.claude/settings.json` and `opencode_manage`'s
/// `~/.config/opencode` / `~/.opencode` roots.
///
/// Identical to [`home_dir`] except for the Unix `$HOME`-unset fallback, which is
/// `/tmp` here instead of `/`. That is not a preference, it is preservation: both
/// call sites read `std::env::var("HOME").unwrap_or_else(|_| "/tmp".into())`
/// before PRD #163 M1 routed them through this module, and #163's bar is
/// byte-for-byte Unix behavior — including in the `$HOME`-unset case, where the
/// paths would otherwise move from `/tmp/.claude/settings.json` to
/// `/.claude/settings.json` (a different file, and one an unprivileged user
/// cannot even create). The fallback lives here, at the seam, rather than as a
/// `cfg` in each call site.
///
/// Windows: exactly [`home_dir`] — `%USERPROFILE%` via the known-folder API. The
/// `/tmp` fallback has no meaning there (nothing loads `C:\tmp\.claude`), and
/// `$HOME` is normally unset on Windows, which is precisely why these two sites
/// had to come through the seam at all.
pub fn home_dir_with_tmp_fallback() -> PathBuf {
    #[cfg(unix)]
    {
        std::env::var("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("/tmp"))
    }
    #[cfg(windows)]
    {
        home_dir()
    }
}

/// The folder an agent built on Node or Bun (Claude Code, Pi, OpenCode) takes
/// `~` to be, in the environment `var` reads. It decides where the agent keeps
/// its own files, so the deck has to look where the agent does.
///
/// Unix: `$HOME`. Windows: `%USERPROFILE%`, else this user's profile folder,
/// which is what `os.homedir()` answers there. `HOME` is not read on Windows,
/// because those agents do not read it either: Git Bash sets one, and it can
/// name another folder.
pub fn node_agent_home(var: impl Fn(&str) -> Option<std::ffi::OsString>) -> Option<PathBuf> {
    let set = |key: &str| var(key).filter(|v| !v.is_empty()).map(PathBuf::from);
    #[cfg(unix)]
    {
        set("HOME")
    }
    #[cfg(windows)]
    {
        set("USERPROFILE").or_else(dirs::home_dir)
    }
}

/// The folder Codex takes `~` to be, in the environment `var` reads.
///
/// Unix: `$HOME`. Windows: this user's profile folder from the system, which
/// no variable changes: Codex asks `dirs::home_dir`, as this does.
pub fn codex_agent_home(var: impl Fn(&str) -> Option<std::ffi::OsString>) -> Option<PathBuf> {
    #[cfg(unix)]
    {
        var("HOME").filter(|v| !v.is_empty()).map(PathBuf::from)
    }
    #[cfg(windows)]
    {
        let _ = var;
        dirs::home_dir()
    }
}

/// The machine's ProgramData folder as Windows names it, whatever the
/// `ProgramData` variable says; `None` where Windows doesn't answer.
#[cfg(windows)]
pub fn program_data_dir() -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::{FOLDERID_ProgramData, SHGetKnownFolderPath};

    let mut text = std::ptr::null_mut::<u16>();
    // SAFETY: the id and `text` outlive the call, and no token (null) asks
    // for the current user.
    let answer =
        unsafe { SHGetKnownFolderPath(&FOLDERID_ProgramData, 0, std::ptr::null_mut(), &mut text) };
    let folder = (answer == 0 && !text.is_null()).then(|| {
        // SAFETY: on success `text` is a NUL-terminated UTF-16 string.
        let wide = unsafe {
            let len = (0..).take_while(|at| *text.add(*at) != 0).count();
            std::slice::from_raw_parts(text, len)
        };
        PathBuf::from(std::ffi::OsString::from_wide(wide))
    });
    // SAFETY: the caller frees what the call left in `text`, on failure too;
    // freeing null does nothing.
    unsafe { CoTaskMemFree(text.cast()) };
    folder
}

/// `path` without the `\\?\` prefix Windows' [`std::fs::canonicalize`] puts on
/// every path, when what follows is a drive or a UNC share: the spelling a user
/// knows, and one this module accepts in an agent's hook command, which a
/// verbatim path is not. Any other path comes back as it is. Text only, so it
/// is tested on every host.
pub fn without_verbatim_prefix(path: &str) -> std::borrow::Cow<'_, str> {
    let Some(rest) = path.strip_prefix(r"\\?\") else {
        return path.into();
    };
    if let Some(share) = rest.strip_prefix(r"UNC\") {
        return format!(r"\\{share}").into();
    }
    match rest.as_bytes() {
        [drive, b':', b'\\', ..] if drive.is_ascii_alphabetic() => rest.into(),
        _ => path.into(),
    }
}

/// The last component of `path`, which a daemon reported, by the rules of that
/// daemon's platform, which the path itself shows (PRD #2829):
/// `C:\Users\me\app` is `app` in an app on Linux too, and a `\` in a Linux
/// folder's name stays part of it. `None` for a root, a drive or a share.
/// `std::path` answers for the platform this process runs on, so it is right
/// only for a path of this machine's. Text only, so it is tested on every host.
pub fn base_name(path: &str) -> Option<&str> {
    let bytes = path.as_bytes();
    let share = bytes.starts_with(br"\\");
    let drive = matches!(bytes, [letter, b':', b'\\' | b'/', ..] if letter.is_ascii_alphabetic());
    if !share && !drive {
        return path.rsplit('/').find(|part| !part.is_empty());
    }
    // What names the root: a drive, or a share's server and folder.
    let (plain, root) = if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
        (rest, 2)
    } else if let Some(rest) = path.strip_prefix(r"\\?\") {
        (rest, 1)
    } else {
        (path, if share { 2 } else { 1 })
    };
    plain
        .split(['\\', '/'])
        .filter(|part| !part.is_empty())
        .skip(root)
        .last()
}

/// `canonical`, the resolved form of `given`, under the drive letter `given`
/// names it by, when that drive is connected to a share: `Z:\proj`, not the
/// `\\?\UNC\server\share\proj` it resolves to (PRD #2828). `cmd.exe` works in the
/// first and not in the second, so an agent is started in the first. `None` for
/// any other folder, and for one a link leads to outside that drive.
#[cfg(windows)]
pub fn under_its_drive_letter(
    given: &std::path::Path,
    canonical: &std::path::Path,
) -> Option<PathBuf> {
    use std::path::{Component, Prefix};
    if !super::shell::is_network_path(canonical) {
        return None;
    }
    let given = super::held_dir::startable(&std::path::absolute(given).ok()?);
    let Some(Component::Prefix(prefix)) = given.components().next() else {
        return None;
    };
    let Prefix::Disk(letter) = prefix.kind() else {
        return None;
    };
    let drive = PathBuf::from(format!("{}:\\", char::from(letter)));
    let below = canonical
        .strip_prefix(std::fs::canonicalize(&drive).ok()?)
        .ok()?;
    let spelled = drive.join(below);
    std::fs::canonicalize(&spelled)
        .is_ok_and(|again| again == canonical)
        .then_some(spelled)
}

/// Only Windows has drive letters.
#[cfg(not(windows))]
pub fn under_its_drive_letter(
    _given: &std::path::Path,
    _canonical: &std::path::Path,
) -> Option<PathBuf> {
    None
}

/// Whether Windows marks `entry` hidden, as it does `AppData` and the old
/// names it keeps for compatibility (`Application Data`, `Cookies`). Elsewhere
/// a leading dot is the only mark, and that is the name's.
#[cfg(windows)]
pub fn is_marked_hidden(entry: &std::fs::DirEntry) -> bool {
    use std::os::windows::fs::MetadataExt as _;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_HIDDEN;
    // Of the entry itself: Windows returned it with the name.
    entry
        .metadata()
        .is_ok_and(|meta| meta.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0)
}

/// Only Windows has the mark.
#[cfg(not(windows))]
pub fn is_marked_hidden(_entry: &std::fs::DirEntry) -> bool {
    false
}

/// The roots of this machine's other drives, when `dir` is the root of a drive
/// or a share: a folder list has no parent to offer there, so without these
/// nothing leads from `C:\` to `D:\`. Empty for any other folder. A drive with
/// nothing in it is named too: Windows lists it, and asking each one could wait
/// for a disk to start.
#[cfg(windows)]
pub fn other_drives(dir: &std::path::Path) -> Vec<String> {
    if dir.parent().is_some() {
        return Vec::new();
    }
    // SAFETY: takes nothing and returns a bit mask.
    let present = unsafe { windows_sys::Win32::Storage::FileSystem::GetLogicalDrives() };
    drives_besides(present, &dir.to_string_lossy())
}

/// Only Windows has drives.
#[cfg(not(windows))]
pub fn other_drives(_dir: &std::path::Path) -> Vec<String> {
    Vec::new()
}

/// The roots of the drives in `present`, whose lowest bit is `A:`, without the
/// one `root` is the root of. Text only, so it is tested on every host.
#[cfg(any(windows, test))]
fn drives_besides(present: u32, root: &str) -> Vec<String> {
    let root = without_verbatim_prefix(root);
    let own = match root.as_bytes() {
        [letter, b':', ..] => Some(letter.to_ascii_uppercase()),
        _ => None,
    };
    (b'A'..=b'Z')
        .filter(|letter| present & (1 << (letter - b'A')) != 0 && Some(*letter) != own)
        .map(|letter| format!("{}:\\", char::from(letter)))
        .collect()
}

/// `path` as the program of a command a person pastes into a terminal of this
/// machine: bare where that works, and quoted for the shell where it needs it.
pub fn pasted_program(path: &str) -> String {
    crate::hook_binary::shell_program(path)
}

/// `path` for a message to a person: without the `\\?\` prefix
/// ([`without_verbatim_prefix`]), and with what a terminal would obey escaped.
pub fn shown(path: &str) -> String {
    crate::untrusted_text::escape_control_and_bidi(&without_verbatim_prefix(path))
}

/// Glue the remainder of a `~`-prefixed path onto the home directory, using the
/// host's own path separator.
///
/// This is issue #1136's first half in one place. The old spelling was a literal
/// `format!("{home}/{rest}")`: right on Unix, where `/` *is* the separator, and
/// on Windows it welded a native home directory onto a forward-slash remainder,
/// so `~/proj` became `C:\Users\me/proj`. That resolves — Win32 accepts `/` —
/// but it is then persisted to `schedules.toml`, shown back to the user, and
/// carried over the protocol as a fire's `working_dir`.
///
/// The Windows branch is the Unix branch with the separator swapped and nothing
/// else. `/` inside `rest` is rewritten too, which is lossless because `/` is
/// never a legal character in a Windows file name; and a `rest` that itself
/// opens with a separator still yields a doubled one, exactly as it does on
/// Unix. Deliberately **not** `Path::components`, which would additionally drop
/// `.` segments and trailing separators — paths this function has always passed
/// through untouched.
///
/// Only the tilde remainder goes through here. A path the user typed with no
/// `~` is left exactly as typed on both platforms, including a Unix-style
/// `/work/space` on Windows: rewriting that is not this issue, and several
/// tests pin it.
pub fn join_home_and_rest(home: &str, rest: &str) -> String {
    join_home_and_rest_for(home, rest, cfg!(windows))
}

/// Pure form of [`join_home_and_rest`], parameterised on which target's rules to
/// apply so both branches are exercised on every host — the Windows branch has
/// no other way to be asserted from Linux CI. Same reason
/// [`is_pipe_name_token`] stays compiled everywhere.
fn join_home_and_rest_for(home: &str, rest: &str, windows_rules: bool) -> String {
    if windows_rules {
        format!("{}\\{}", home, rest.replace('/', "\\"))
    } else {
        format!("{home}/{rest}")
    }
}

/// Strip a leading tilde-plus-separator prefix, returning the rest of the path.
///
/// Unix: `~/` only. `\` is a legal character in a Unix file name, so `~\proj`
/// there names a directory and must not be read as a tilde path.
///
/// Windows: `~/` **or** `~\`, since both are path separators there. A Windows
/// user typing the native `~\proj` previously got no expansion at all — it
/// missed the `~/` test, was then judged relative, and so came back joined onto
/// the home directory as `C:\Users\me\~\proj`, naming a literal `~`
/// directory (issue #1136).
///
/// A bare `~` is not handled here: it has no remainder to return, and its
/// expansion is the home directory itself.
pub fn strip_tilde_prefix(input: &str) -> Option<&str> {
    strip_tilde_prefix_for(input, cfg!(windows))
}

/// Pure form of [`strip_tilde_prefix`], parameterised on which target's rules to
/// apply so both branches are exercised on every host.
fn strip_tilde_prefix_for(input: &str, windows_rules: bool) -> Option<&str> {
    if let Some(rest) = input.strip_prefix("~/") {
        return Some(rest);
    }
    if windows_rules {
        return input.strip_prefix(r"~\");
    }
    None
}

/// Current real uid, used to namespace the `/tmp` fallback sockets per user.
/// Wraps `getuid(2)` so the single `unsafe` lives in one place.
///
/// Unix-only: Windows has no uid concept and namespaces its named-pipe
/// endpoints by username instead (see [`endpoint_user_suffix`]).
#[cfg(unix)]
pub fn current_uid() -> u32 {
    // SAFETY: `getuid(2)` is async-signal-safe and has no failure mode; it
    // simply returns the calling process's real uid.
    unsafe { libc::getuid() }
}

/// Per-user namespacing suffix for the Windows named-pipe endpoints — the
/// Win32 analogue of the per-uid `/tmp` socket suffix.
///
/// **PRD #163, release-gating.** The #42 skeleton read `%USERNAME%` and fell
/// back to the literal `"user"` when it was unset, which *collides across
/// users*: two accounts on one host would compute the same pipe name, so the
/// loser's clients would be handed to the winner's daemon. The uid this
/// replaces never collides, and neither may its Windows counterpart.
///
/// The source is therefore the **current user's SID** (`S-1-5-21-…`), read from
/// the process token — the exact analogue of `getuid(2)` — and not `%USERNAME%`:
///
/// - A SID is unique. `%USERNAME%` is not: `DOMAIN_A\alice` and `DOMAIN_B\alice`
///   logged into the same machine both report `alice`.
/// - A SID cannot be *steered*. An env var can, and the daemon, the ui/attach
///   client, and the hook client (which runs inside an agent's deliberately
///   scrubbed environment) must all derive the *same* endpoint name — an agent
///   whose `%USERNAME%` was unset or rewritten would otherwise compute a
///   different pipe name, or be pointed at a foreign one.
///
/// Resolved once and cached: a process's token user SID cannot change.
///
/// When the SID cannot be read, or is not usable as a name segment, there is
/// no non-colliding source left, so this is an error (per the PRD: "a
/// non-colliding fallback **or hard error**") rather than a silent collision.
/// It used to be a panic; since PRD #164 it is an [`std::io::Error`], which
/// the CLI's [`default_endpoints_preflight`] reports with its remedy before
/// any command runs, and which the spawn lock returns as a failed acquisition.
/// `DOT_AGENT_DECK_SOCKET` / `DOT_AGENT_DECK_ATTACH_SOCKET` are consulted
/// *before* this function and bypass it entirely, so an explicit endpoint name
/// is always available as an escape hatch for the endpoints.
#[cfg(windows)]
pub fn endpoint_user_suffix() -> std::io::Result<String> {
    static SUFFIX: std::sync::OnceLock<Result<String, String>> = std::sync::OnceLock::new();
    SUFFIX
        .get_or_init(|| user_token_from_sid(current_user_sid().map_err(|err| err.to_string())))
        .clone()
        .map_err(std::io::Error::other)
}

/// What a user does when the per-user pipe names cannot be derived: name both
/// endpoints explicitly, which bypasses [`endpoint_user_suffix`].
#[cfg_attr(not(windows), allow(dead_code))]
const PIPE_USER_REMEDY: &str = "set DOT_AGENT_DECK_SOCKET and DOT_AGENT_DECK_ATTACH_SOCKET \
                                to explicit per-user pipe names";

/// [`endpoint_user_suffix`]'s decision over the SID read (or why it could not
/// be read): the SID itself when it is a safe name segment, otherwise an error
/// that refuses a colliding fallback. Pure, so it is tested on every platform.
#[cfg_attr(not(windows), allow(dead_code))]
fn user_token_from_sid(sid: Result<String, String>) -> Result<String, String> {
    match sid {
        Ok(sid) if is_pipe_name_token(&sid) => Ok(sid),
        Ok(sid) => Err(format!(
            "the current user's SID {sid:?} is not usable as a per-user name segment; \
             refusing a colliding fallback"
        )),
        Err(err) => Err(format!(
            "cannot read the current user's SID for the per-user names ({err}); \
             refusing a colliding fallback"
        )),
    }
}

/// PRD #164 (pre-release robustness, finding b): whether this process can name
/// the deck's default endpoints, checked by the CLI before any command runs so
/// a failure reaches the user as an error with its remedy instead of a panic.
///
/// Unix always can. On Windows the default pipe names carry the current
/// user's SID ([`endpoint_user_suffix`]); when both `DOT_AGENT_DECK_SOCKET` and
/// `DOT_AGENT_DECK_ATTACH_SOCKET` are set, no default is resolved, so the SID
/// is not needed for them. Once this has passed, the cached SID cannot fail
/// later in the process, so [`resolve_socket_path`] and
/// [`resolve_attach_socket_path`] stay infallible.
///
/// `carried` is the environment this process hands to the daemon it starts
/// (`daemon supervise --env`), which names an endpoint as well as its own
/// environment does. It is empty for a command that resolves an endpoint
/// itself: such a command does not see a carried value.
pub fn default_endpoints_preflight(carried: &[(String, String)]) -> Result<(), String> {
    #[cfg(windows)]
    {
        default_endpoints_preflight_with(
            carried,
            |name| std::env::var(name).is_ok(),
            || endpoint_user_suffix().map_err(|err| err.to_string()),
        )
    }
    #[cfg(not(windows))]
    {
        let _ = carried;
        Ok(())
    }
}

/// [`default_endpoints_preflight`]'s Windows half with this process's
/// environment and the user token's lookup injected, so the CLI's tests can
/// fail the SID on any platform.
#[doc(hidden)]
pub fn default_endpoints_preflight_with(
    carried: &[(String, String)],
    in_environment: impl Fn(&str) -> bool,
    user_token: impl FnOnce() -> Result<String, String>,
) -> Result<(), String> {
    // Windows reads variable names without regard to case.
    let named = |name: &str| {
        in_environment(name) || carried.iter().any(|(n, _)| n.eq_ignore_ascii_case(name))
    };
    preflight_with(
        named("DOT_AGENT_DECK_SOCKET"),
        named("DOT_AGENT_DECK_ATTACH_SOCKET"),
        user_token,
    )
}

/// [`default_endpoints_preflight_with`]'s decision, over whether each endpoint
/// is overridden and the user token's lookup.
fn preflight_with(
    hook_overridden: bool,
    attach_overridden: bool,
    user_token: impl FnOnce() -> Result<String, String>,
) -> Result<(), String> {
    if hook_overridden && attach_overridden {
        return Ok(());
    }
    user_token()
        .map(drop)
        .map_err(|err| format!("{err} — {PIPE_USER_REMEDY}"))
}

/// The Windows default pipe name for `role` (`hook` or `attach`).
///
/// [`default_endpoints_preflight`] has already reported an unusable SID and
/// stopped the CLI before any command resolves an endpoint, and the SID is
/// cached, so the error arm is reached only by a caller that skipped the
/// preflight. It still refuses rather than fall back to a shared name.
#[cfg(windows)]
fn default_pipe_name(role: &str) -> PathBuf {
    match endpoint_user_suffix() {
        Ok(user) => PathBuf::from(format!(r"\\.\pipe\dot-agent-deck-{user}-{role}")),
        Err(err) => panic!("{err} — {PIPE_USER_REMEDY}"),
    }
}

/// Whether `token` is safe to embed as the per-user segment of a
/// `\\.\pipe\dot-agent-deck-<token>-…` name: non-empty (an empty segment would
/// collide with every other empty one), restricted to characters that cannot
/// escape the pipe namespace (`\` is the pipe-name separator; `/` and whitespace
/// are rejected for the same reason), and short enough that the longest fixed
/// prefix+suffix around it (`\\.\pipe\dot-agent-deck-` + `-attach`, 31 chars)
/// still fits the 256-character named-pipe limit.
///
/// Compiled on every platform — it is pure data, so the rule stays unit-testable
/// on Linux CI where the `#[cfg(windows)]` caller is absent.
#[cfg_attr(not(windows), allow(dead_code))]
fn is_pipe_name_token(token: &str) -> bool {
    !token.is_empty()
        && token.len() <= 200
        && token
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// The current user's SID in canonical string form, cached, **without**
/// [`endpoint_user_suffix`]'s name-segment check (PRD #163 M4).
///
/// `endpoint_user_suffix` refuses a SID that is not a safe name segment: it
/// feeds a pipe *name*, and the only alternative there is a colliding fallback.
/// The filesystem security backend needs the SID itself, and fails the
/// individual operation closed when it is unreadable, so it reads the same one
/// cached value as a `Result`. Both go through this,
/// which is what keeps the pipe name, the pipe's DACL, the spawn mutex's DACL and
/// the config-file DACLs from ever disagreeing about which user we are.
///
/// A process's token user SID cannot change, so the result (success *or* failure)
/// is resolved once. The error is cached as a string because [`std::io::Error`]
/// is not `Clone`; the kind is not load-bearing — every consumer treats "cannot
/// read our own SID" as fatal-for-this-operation.
#[cfg(windows)]
pub(crate) fn current_user_sid() -> std::io::Result<String> {
    static SID: std::sync::OnceLock<Result<String, String>> = std::sync::OnceLock::new();
    match SID.get_or_init(|| token_sid_string(TokenSid::User).map_err(|err| err.to_string())) {
        Ok(sid) => Ok(sid.clone()),
        Err(message) => Err(std::io::Error::other(message.clone())),
    }
}

/// The SID the process token assigns as the owner of objects it creates without
/// an explicit owner (its `TokenOwner`), in canonical string form, cached.
///
/// For an ordinary token this is the user's own SID. Under an elevated
/// administrator token it is normally `BUILTIN\Administrators` (`S-1-5-32-544`),
/// so a file the process creates with a default security descriptor is owned by
/// that group rather than by [`current_user_sid`] — which is why a check on such
/// a file has to accept this SID too. A token's default owner is fixed for the
/// life of the process for our purposes (nothing here calls
/// `SetTokenInformation`), so it is resolved once, like the user SID.
#[cfg(windows)]
pub(crate) fn token_default_owner_sid() -> std::io::Result<String> {
    static SID: std::sync::OnceLock<Result<String, String>> = std::sync::OnceLock::new();
    match SID
        .get_or_init(|| token_sid_string(TokenSid::DefaultOwner).map_err(|err| err.to_string()))
    {
        Ok(sid) => Ok(sid.clone()),
        Err(message) => Err(std::io::Error::other(message.clone())),
    }
}

/// Which SID [`token_sid_string`] reads from the process token.
#[cfg(windows)]
#[derive(Clone, Copy)]
enum TokenSid {
    /// `TokenUser`: the user the process runs as.
    User,
    /// `TokenOwner`: the owner given to objects created without one.
    DefaultOwner,
}

/// Read one SID from the calling process's token and return it in the
/// canonical string form (`S-<revision>-<authority>-<sub-authority>…`).
///
/// Uses the token rather than any env var so the value is identical in the
/// daemon and in every client, however their environments were scrubbed (see
/// [`endpoint_user_suffix`]).
#[cfg(windows)]
fn token_sid_string(which: TokenSid) -> std::io::Result<String> {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::TOKEN_QUERY;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    /// Closes the opened process token on every exit path below.
    struct TokenHandle(HANDLE);
    impl Drop for TokenHandle {
        fn drop(&mut self) {
            // SAFETY: `self.0` came from a successful `OpenProcessToken` and is
            // closed exactly once, here.
            unsafe { CloseHandle(self.0) };
        }
    }

    let mut raw_token: HANDLE = std::ptr::null_mut();
    // SAFETY: `GetCurrentProcess` returns a pseudo-handle that needs no release;
    // `raw_token` is a valid out-pointer for the duration of the call.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw_token) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    let token = TokenHandle(raw_token);
    sid_in_token(token.0, which)
}

/// The user SID of the account whose `token` this is: a pipe client's, or in a
/// test another account's.
#[cfg(windows)]
pub(crate) fn user_sid_in_token(
    token: windows_sys::Win32::Foundation::HANDLE,
) -> std::io::Result<String> {
    sid_in_token(token, TokenSid::User)
}

/// Read one SID from `token`, which must be open for `TOKEN_QUERY`, in the
/// canonical string form.
#[cfg(windows)]
fn sid_in_token(
    token: windows_sys::Win32::Foundation::HANDLE,
    which: TokenSid,
) -> std::io::Result<String> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{
        GetTokenInformation, TOKEN_OWNER, TOKEN_USER, TokenOwner, TokenUser,
    };

    let class = match which {
        TokenSid::User => TokenUser,
        TokenSid::DefaultOwner => TokenOwner,
    };

    // Documented size probe: a null buffer fails with ERROR_INSUFFICIENT_BUFFER
    // and reports the required byte count.
    let mut needed: u32 = 0;
    // SAFETY: null buffer + zero length is the probe form; `needed` is a valid
    // out-pointer.
    unsafe { GetTokenInformation(token, class, std::ptr::null_mut(), 0, &mut needed) };
    if needed == 0 {
        return Err(std::io::Error::last_os_error());
    }

    // `TOKEN_USER` and `TOKEN_OWNER` both lead with a pointer, so the buffer
    // must be pointer-aligned; a `Vec<u8>` is only byte-aligned. `Vec<u64>` is
    // (over-)aligned for every Windows target we build.
    let mut buf = vec![0u64; needed.div_ceil(8) as usize];
    // SAFETY: `buf` owns at least `needed` bytes of writable, 8-byte-aligned
    // storage, and `needed` is passed as its true length.
    if unsafe { GetTokenInformation(token, class, buf.as_mut_ptr().cast(), needed, &mut needed) }
        == 0
    {
        return Err(std::io::Error::last_os_error());
    }

    // SAFETY: on success the buffer holds the structure `class` names (a
    // `TOKEN_USER` or a `TOKEN_OWNER`) followed by the variable-length SID it
    // points into; both stay valid as long as `buf`.
    let sid = match which {
        TokenSid::User => unsafe { (*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid },
        TokenSid::DefaultOwner => unsafe { (*buf.as_ptr().cast::<TOKEN_OWNER>()).Owner },
    };

    let mut wide: *mut u16 = std::ptr::null_mut();
    // SAFETY: `sid` is the token's SID and `wide` a valid out-pointer; on
    // success the callee hands back a `LocalAlloc`'d NUL-terminated string.
    if unsafe { ConvertSidToStringSidW(sid, &mut wide) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    let mut len = 0usize;
    // SAFETY: `wide` is NUL-terminated, so the scan stops inside the allocation.
    while unsafe { *wide.add(len) } != 0 {
        len += 1;
    }
    // SAFETY: `len` UTF-16 units of the live `LocalAlloc`'d buffer.
    let sid_string = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(wide, len) });
    // SAFETY: frees exactly the buffer `ConvertSidToStringSidW` allocated;
    // `wide` is not read again.
    unsafe { LocalFree(wide.cast()) };

    Ok(sid_string)
}

/// The crate's own package name — the literal fallback [`binary_name`] returns
/// when `current_exe()` is unavailable or genuinely unusable (an error, an
/// empty or non-UTF-8 path), and the single source of truth every other such
/// fallback in the crate should read rather than re-typing the literal
/// `"dot-agent-deck"`.
pub const DEFAULT_BINARY_NAME: &str = env!("CARGO_PKG_NAME");

/// The command word generated text uses to tell an agent to run **this** deck
/// — the `delegate` / `work-done` / `pane` CLI examples in
/// `orchestrator_context::build_orchestrator_context`,
/// `state::work_done_footer` and `dispatch::dispatch_prompt`, and the `pane
/// restart` remedy the daemon's busy-worker refusal and worker-exited /
/// worker-blocked notices name. It is the
/// running executable's own **absolute path** ([`std::env::current_exe`]),
/// spelled and quoted for a POSIX shell by [`posix_command_word`], so a path
/// containing whitespace still parses as one argument.
///
/// **Always a path, never a bare name (issue #549).** Those examples are not
/// run by this process. They are run later, by a delegated agent's shell, with
/// that shell's `$PATH` — commonly a login shell that sourced profile files the
/// deck process never saw. Until #549 this function emitted the bare file name
/// whenever a first-match walk of the deck's OWN `$PATH` landed on the running
/// executable, and its doc already conceded that the deck's `$PATH` is "only a
/// proxy" for the consuming agent's. A verified proxy is still a proxy: a
/// worker whose shell put `~/bin` first ran `~/bin/dot-agent-deck` with the
/// `work-done` arguments, and because `delegate` and `work-done` are
/// fire-and-forget over the unversioned hook socket, the report simply never
/// arrived — no error anywhere. `orchestration/delegate/020` reproduces it
/// end to end. A path contains a `/`, and POSIX (XCU 2.9.1.1) makes such a
/// command word a pathname rather than a `$PATH` lookup, so it names the same
/// file whatever `$PATH` the consuming shell has.
///
/// The cost is readability — `/home/me/.local/bin/dot-agent-deck work-done …`
/// instead of `dot-agent-deck work-done …` — and it was taken deliberately.
/// The alternative the issue names, keeping the bare name and prefixing a
/// fixed `PATH=…` to each example, is longer than the path it avoids, and it
/// still leaves resolution to a lookup in a directory list instead of naming
/// the file. What an absolute path does **not** buy is protection against the
/// file itself being replaced between composing the text and running it; no
/// spelling of a command word can.
///
/// **Symlink resolution is platform-dependent — this is a fact about the
/// platform, not a choice this function makes.** On macOS `current_exe()` is
/// backed by `_NSGetExecutablePath`, which reports the path the process was
/// INVOKED as, so a symlink stays a symlink; on Linux it reads
/// `/proc/self/exe`, which the kernel resolves fully, so a symlink returns its
/// TARGET's path. Either names the running binary. A Linux executable that
/// was replaced on disk while this process kept running is reported as
/// `<path> (deleted)`; that suffix is dropped ([`strip_replaced_binary_suffix`])
/// so the word names the install location the replacement now occupies.
///
/// **The path is absolutised here (issue #560).** `current_exe()` is not
/// documented to return an absolute path and on macOS does not — it is the
/// invocation path — so a deck launched as `./target/release/dot-agent-deck`
/// used to emit that relative word, which a worker then resolved against ITS
/// OWN cwd (an orchestration directory or a git worktree) and failed.
/// [`std::path::absolute`] closes it: purely lexical plus the cwd, no
/// filesystem access, and — unlike [`std::fs::canonicalize`] — it does not
/// resolve symlinks, so it takes no position on the symlink behaviour above.
///
/// **The emitted word targets a POSIX shell on every platform, including
/// Windows (issue #561)**, and on Windows PowerShell and `cmd.exe` as well,
/// because an agent's shell there can be any of the three (PRD #2829,
/// [`any_shell_word`]). A Windows
/// path is respelled with `/` separators before quoting — lossless, since `/`
/// is not a legal character in a Windows file name — because a POSIX shell
/// looks a `/`-free word up in `$PATH` however well it is quoted.
///
/// [`DEFAULT_BINARY_NAME`] — a bare name, and therefore exposed to exactly
/// the `$PATH` difference above — is the fallback only when `current_exe()`
/// itself is unusable: an error, a path with no file name, (Unix) a path that
/// is not valid UTF-8, a path that cannot be made absolute, a path carrying
/// a character the surrounding TEXT cannot hold ([`is_prose_safe_path`]), or
/// a Windows verbatim/device path with no POSIX spelling (see
/// [`posix_command_word`]).
///
/// Under the `e2e` feature the executable consulted is
/// [`effective_current_exe`]'s test override, which the harness points at the
/// built deck binary; the path emitted is then that binary's, by the same
/// rule.
pub fn binary_name() -> String {
    resolve_binary_name(effective_current_exe())
}

/// The absolute path this build should write into **another program's
/// persistent configuration** — a hook command in `~/.claude/settings.json` or
/// `~/.codex/hooks.json`, or the OpenCode plugin's
/// `BINARY_PATH` (PRD #381).
///
/// This is deliberately **not** [`binary_name`] and deliberately not built on
/// it. `binary_name()` answers "what text tells an agent to run the deck", and
/// its best answer is often a BARE name the agent's own shell resolves through
/// `$PATH`. That answer is never acceptable here: these commands run under
/// `/bin/sh` with an environment the deck does not control, and the field
/// failure this function exists for was exactly a `sh` `$PATH` miss
/// (`/bin/sh: 1: …/target/release/dot-agent-deck: not found`). Everything this
/// returns is an absolute path to a file that existed at resolution time —
/// never a bare name, never relative.
///
/// Resolution order:
///
/// 1. `current_exe()`, when it is a usable absolute path to an executable file
///    that is **not** a cargo build artifact ([`is_build_artifact_path`]) and
///    that sits at an **install location** ([`is_installed_location`]). An
///    installed binary performing its own install is the normal, correct case
///    and must keep working.
/// 2. It is NOT such a path, so an install is looked for instead:
///    - **2a.** `<home>/.local/bin/dot-agent-deck`, when that exists and is
///      executable — the same choice `remote.rs`'s remote install already
///      makes ("Use the absolute path consistently");
///    - **2b.** otherwise the first `dot-agent-deck` reachable through an
///      absolute, non-artifact `$PATH` entry, as its own absolute path.
/// 3. No install was found, so — as a **last resort** — `current_exe()` again,
///    on the weaker condition that it is a usable absolute executable file and
///    not a cargo artifact, with a `tracing::warn!` saying it was pinned
///    without being vouched for.
/// 4. Otherwise **refuse**: return `Err`, and the caller writes nothing at all.
///
/// **Every path this returns must be one only you and root can change**
/// (issue #732, [`untrusted_writer`]). The file it names, every directory the
/// kernel walks to reach it, and every symlink on the way — the link's own
/// directories and its target's — must be owned by the current user or root,
/// and writable by no one else, a sticky directory and a group the user alone
/// is in excepted ([`TrustedWriters`]). On Windows the same question is asked
/// of owners and DACLs, with SYSTEM, Administrators and TrustedInstaller in
/// root's place (PRD #164). A candidate failing that at step 1,
/// 1b, 2a or 2b is skipped and resolution continues; step 3 failing it is a
/// refusal. The candidates skipped this way are named in the refusal, and in a
/// warning whenever another candidate is pinned instead, so an install the
/// deck passed over is not a mystery.
///
/// `current_exe()` failing outright is a refusal too, **never** a fallback to
/// [`DEFAULT_BINARY_NAME`] (issue #536). A bare `dot-agent-deck` in a file
/// Claude Code hands to `/bin/sh` re-opens the same `$PATH` miss in the one
/// place the deck can least afford it, and unlike [`binary_name`]'s consumers
/// there is no shell here whose `$PATH` might still save it.
///
/// **Steps 1 and 3 are the same path judged twice, and the gap between them is
/// issue #1140.** Until that issue there was only step 1, asking "is this not
/// under `target/{debug,release}`" — so a build copied somewhere scratch to run
/// (the field case was `/var/tmp/dad-branch/bin/dot-agent-deck`, a branch build
/// pinned there to drive an isolated sandbox daemon) was treated as exactly as
/// durable as a real install and written into the **global** config of every
/// supported agent, *beside* the installed release's own entries rather than
/// replacing them (the installers normalise only rules naming the same binary,
/// so two paths mean two rules).
///
/// The resolver already knew what durable meant — its own fallbacks search
/// `~/.local/bin` and `$PATH` and nothing else — and step 1 was exempt from
/// that definition, keeping a path the resolver would never have *chosen*. It
/// no longer is. What replaces the old single test is a **three-way** policy,
/// and the middle case is the one the old code had no room for:
///
/// - **known ephemeral** (a cargo artifact) — refused, however little else
///   there is. Unchanged, and `hooks/install/005` pins it.
/// - **known durable** (an install) — used, and *preferred*: that is the whole
///   of #1140's fix, because the string that comes back is then the one the
///   config already carries, so the write adds nothing instead of a second set
///   of rules.
/// - **not vouched for** (anything else) — used only at step 3, once no
///   install has been found, and logged when it is.
///
/// Refusing that third case outright was the first shape of this fix and was
/// wrong: the machine whose only deck IS that binary is a real configuration —
/// a packaged desktop running its bundled sidecar with no CLI installed
/// alongside — and there a refusal means no agent hooks at all rather than
/// caution. See the comment on step 3 itself.
///
/// **The 2a candidate is deliberately NOT canonicalized.** On Linux
/// `current_exe()` reads `/proc/self/exe`, which the kernel resolves fully, so
/// a user who runs `~/.local/bin/dot-agent-deck` where that is a symlink into
/// a cargo target directory arrives at step 1 holding a `target/` path, falls
/// through to 2a, and gets the durable **symlink** path written. That is the
/// desired outcome — canonicalizing 2a would resolve it straight back to the
/// artifact and defeat the fix. It is also what lets the e2e harness point a
/// sandbox `~/.local/bin` at the binary under test. Issue #732 kept this half
/// and settled the other: the *spelling* written is the link, judged for
/// durability by its name, while *trust* is judged through it, because
/// whoever can rewrite the target runs code at every hook just as surely as
/// whoever can rewrite the link.
///
/// **"Exists and is executable" is the whole gate — a candidate is never
/// executed** (PRD #381 Open Question 5, decided deliberately). This does a
/// `stat` and, on Unix, checks the executable bit; it spawns nothing. Running
/// a candidate to prove it works would put a subprocess on the silent
/// dashboard-startup path and add a new failure mode there, to catch a
/// version-skew problem the PRD puts out of scope: an installed deck of a
/// different version is still a *durable* path, which is all this function
/// claims to find. Issue #1637 does compare versions, but in the automatic
/// installer and never here: it runs `<pinned> --version` on a binary an
/// agent's config ALREADY names, bounded and cached
/// ([`crate::hook_binary::probe_version`]), to decide whether this copy should
/// take that pin over. No candidate this function returns is executed.
pub fn durable_binary_path() -> Result<String, String> {
    durable_binary_resolution().map(|resolved| resolved.path)
}

/// What a path [`durable_binary_path`] resolves is pinned into, which decides
/// how its refusals and warnings are worded and the command they end by
/// asking for (PRD #164 review R9). The resolution itself is the same for
/// both.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PinPurpose {
    /// Agent hook commands (`hooks install`, the automatic installer).
    Hooks,
    /// The daemon's login service (`daemon install`): a systemd unit, a
    /// launchd agent or a Windows logon task.
    Service,
}

impl PinPurpose {
    /// Where the path is written, after "into".
    fn target(self) -> &'static str {
        match self {
            Self::Hooks => "agent hook config",
            Self::Service => "the daemon's login service",
        }
    }

    /// What runs the pinned path, for the trust refusal.
    fn runner(self) -> &'static str {
        match self {
            Self::Hooks => "every hook would run it as you",
            Self::Service => "the daemon's login service would run it as you",
        }
    }

    /// The command that writes the pin again once the deck is installed.
    fn command(self) -> &'static str {
        match self {
            Self::Hooks => "dot-agent-deck hooks install",
            Self::Service => "dot-agent-deck daemon install",
        }
    }

    /// What a pin to a path that will not exist is worse than.
    fn worse_than(self) -> &'static str {
        match self {
            Self::Hooks => {
                "a hook command pointing at a path that will not exist is worse than no hook at all"
            }
            Self::Service => {
                "a service pointing at a path that will not exist is worse than no service at all"
            }
        }
    }
}

/// [`durable_binary_path`] for `purpose`, worded for it.
pub fn durable_binary_path_for(purpose: PinPurpose) -> Result<String, String> {
    durable_binary_resolution_for(
        effective_current_exe(),
        &home_dir(),
        std::env::var_os("PATH").as_deref(),
        &TrustedWriters::current(),
        purpose,
    )
    .map(|resolved| resolved.path)
}

/// Which arm of [`durable_binary_path_with`] produced a path (issue #1637), so
/// the automatic installer can tell "this running binary IS an install" from
/// "this binary resolved to another file".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResolutionArm {
    /// Steps 1 and 1b: the running binary itself, at an install location or
    /// behind an installed name that resolves to it.
    Running,
    /// Steps 2a and 2b: another file, an install the running binary found.
    Install,
    /// Step 3: the running binary, pinned because nothing better exists.
    LastResort,
}

/// A path [`durable_binary_path_with`] resolved, with the arm that produced
/// it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolved {
    pub path: String,
    pub arm: ResolutionArm,
}

/// [`durable_binary_path`] with the arm that produced the path.
pub fn durable_binary_resolution() -> Result<Resolved, String> {
    durable_binary_resolution_with(
        effective_current_exe(),
        &home_dir(),
        std::env::var_os("PATH").as_deref(),
    )
}

/// [`durable_binary_path`] with its three environmental inputs injected: the
/// running executable, the home anchor step 2a hangs off, and the `$PATH`
/// value step 2b walks.
///
/// Public because it is the seam PRD #381 M3 exists to open. `hooks_manage`'s
/// auto-install seam used to hardcode `let binary_path =
/// "dot-agent-deck".to_string();`, so **no test ever executed the derivation
/// that produced the field defect** — the PRD calls closing that its
/// highest-value milestone. A test has to be able to drive this with a
/// `…/target/release/dot-agent-deck` `current_exe()` of its own choosing, and
/// a real unusable `current_exe()` cannot be manufactured on demand.
///
/// Only the **inputs** are synthetic. The existence and executable-bit checks
/// are the real ones against the real filesystem, and the `$PATH` walk is the
/// real one — [`first_durable_path_match`] is pure over its `path` argument —
/// so a test that passes a `tempfile` home and a
/// `tempfile`-backed `$PATH` exercises production logic rather than a parallel
/// copy of it.
pub fn durable_binary_path_with(
    current_exe: std::io::Result<PathBuf>,
    home: &Path,
    path_value: Option<&std::ffi::OsStr>,
) -> Result<String, String> {
    durable_binary_resolution_with(current_exe, home, path_value).map(|resolved| resolved.path)
}

/// [`durable_binary_path_with`] with the arm that produced the path.
pub fn durable_binary_resolution_with(
    current_exe: std::io::Result<PathBuf>,
    home: &Path,
    path_value: Option<&std::ffi::OsStr>,
) -> Result<Resolved, String> {
    durable_binary_resolution_judged(current_exe, home, path_value, &TrustedWriters::current())
}

/// [`durable_binary_resolution_with`] with the fourth input, who counts as a
/// trusted writer, injected too — so a test can name a group the fixture's
/// files belong to as untrusted without depending on the box's umask or group
/// layout.
fn durable_binary_resolution_judged(
    current_exe: std::io::Result<PathBuf>,
    home: &Path,
    path_value: Option<&std::ffi::OsStr>,
    writers: &TrustedWriters,
) -> Result<Resolved, String> {
    durable_binary_resolution_for(current_exe, home, path_value, writers, PinPurpose::Hooks)
}

/// [`durable_binary_resolution_judged`] worded for `purpose` ([`PinPurpose`]).
fn durable_binary_resolution_for(
    current_exe: std::io::Result<PathBuf>,
    home: &Path,
    path_value: Option<&std::ffi::OsStr>,
    writers: &TrustedWriters,
    purpose: PinPurpose,
) -> Result<Resolved, String> {
    let name = durable_binary_file_name();
    let installed = home.join(".local").join("bin").join(&name);
    // Issue #732: every candidate that existed but failed the trust policy,
    // with why, so whichever answer comes back can name them. A `RefCell`
    // because the check that records them and the arms that report them are
    // two closures alive at once.
    let passed_over: std::cell::RefCell<Vec<(PathBuf, String)>> = Default::default();
    let trusted = |candidate: &Path| match untrusted_writer(candidate, writers) {
        None => true,
        Some(reason) => {
            let mut passed_over = passed_over.borrow_mut();
            if !passed_over.iter().any(|(path, _)| path == candidate) {
                passed_over.push((candidate.to_path_buf(), reason));
            }
            false
        }
    };
    // Not silent when a candidate was passed over: the pin then names a
    // different copy than the one the user may expect, possibly an older one
    // later on `$PATH`. The last resort logs its own warning, which carries the
    // same note.
    let resolved = |path: String, arm: ResolutionArm| {
        let passed_over = passed_over.borrow();
        if arm != ResolutionArm::LastResort && !passed_over.is_empty() {
            tracing::warn!(
                "pinning `{path}` into {} instead of a copy the trust policy refused.{} {}",
                purpose.target(),
                passed_over_note(&passed_over, Some(Path::new(&path))),
                trust_repair_advice(&installed, purpose)
            );
        }
        Ok(Resolved { path, arm })
    };

    let exe = match current_exe {
        Ok(exe) => exe,
        // Issue #536: this is a refusal, NOT a fall back to the bare crate
        // name. See the doc comment above.
        Err(e) => {
            return Err(format!(
                "refusing to write dot-agent-deck into {}: the running executable's own path is \
                 unavailable ({e}), so there is no absolute path to write, and a bare command \
                 name would be resolved by whatever `$PATH` it happens to run with. {}",
                purpose.target(),
                repair_advice(&installed, purpose)
            ));
        }
    };
    // `current_exe()` is only guaranteed absolute on Linux (`/proc/self/exe`);
    // on macOS it reports the invocation path (issue #560), so absolutise
    // before deciding anything about it. Purely lexical plus the cwd, and
    // deliberately not `canonicalize` — resolving symlinks here would turn a
    // durable `~/.local/bin` launch into the artifact it points at.
    let absolute = std::path::absolute(&exe).unwrap_or(exe);

    // Issue #1140: `is_installed_location` is what holds step 1 to steps 2a and
    // 2b's own standard. Without it a scratch copy of the deck — outside
    // `target/`, so past the artifact check — was persisted into every agent's
    // global hook config beside the installed release's entries.
    if !is_build_artifact_path(&absolute)
        && is_installed_location(&absolute, home, path_value)
        && is_executable_file(&absolute)
        && trusted(&absolute)
        && let Some(path) = durable_path_string(&absolute)
    {
        return resolved(path, ResolutionArm::Running);
    }

    // Step 1b (issue #1372): an installed NAME for the running binary — the
    // `~/.local/bin` entry or a `$PATH` entry that resolves to the same file.
    // This is how a package manager's link is recognised when `current_exe()`
    // has already been resolved through it: on Linux `/proc/self/exe` names a
    // Homebrew deck's `Cellar/<version>` keg, never `<prefix>/bin`, so step 1
    // misses it and step 2a would pin a *different* binary that happens to sit
    // at `~/.local/bin` — on a remote with both installs, a stale copy. Same
    // candidates and the same checks as 2a and 2b, in the same order, so the
    // only answer this can change is one where 2a or 2b would have named a
    // file that is not the one running. Skipped for a running build artifact,
    // so a link into `target/` never outranks a real install (issue #1140).
    if let Ok(running) = std::fs::canonicalize(&absolute)
        && !is_build_artifact_path(&running)
    {
        let path_candidates = path_value
            .into_iter()
            .flat_map(std::env::split_paths)
            .filter(|dir| !is_untrustworthy_path_entry(dir))
            .map(|dir| dir.join(&name));
        for candidate in std::iter::once(installed.clone()).chain(path_candidates) {
            if !is_build_artifact_path(&candidate)
                && is_executable_file(&candidate)
                && std::fs::canonicalize(&candidate).is_ok_and(|c| c == running)
                && trusted(&candidate)
                && let Some(path) = durable_path_string(&candidate)
            {
                return resolved(path, ResolutionArm::Running);
            }
        }
    }

    if !is_build_artifact_path(&installed)
        && is_executable_file(&installed)
        && trusted(&installed)
        && let Some(path) = durable_path_string(&installed)
    {
        return resolved(path, ResolutionArm::Install);
    }

    if let Some(path_value) = path_value
        && let Some(found) = first_durable_path_match(path_value, &name, &trusted)
        && let Some(path) = durable_path_string(&found)
    {
        return resolved(path, ResolutionArm::Install);
    }

    // Step 3 — the LAST RESORT, and the third arm of a three-way policy rather
    // than a hole in a two-way one (issue #1140, Greptile P1 on PR #1156).
    //
    // A cargo artifact is KNOWN ephemeral and is refused however little else
    // there is (PRD #381; `hooks/install/005` pins it). An install is KNOWN
    // durable and wins above. This arm is for the third case the old code
    // conflated with the second: a path nothing here can VOUCH for. Preferring
    // an install over it is the whole of #1140's fix; refusing it outright is
    // a step further that costs more than it buys, because the machine whose
    // only deck is this binary is a real configuration — a packaged desktop
    // starting its bundled sidecar with no CLI installed alongside it (the
    // sidecar is declared in `desktop/src-tauri/tauri.bundle.conf.json`, and
    // `daemon_bridge::resolve_daemon_executable` prefers it over `$PATH`).
    // There, a refusal is not caution: it is no agent hooks at all, forever,
    // reported only as a `tracing::warn!` nobody reads. A pin the self-heal can
    // repair once something better exists is the better failure.
    //
    // Issue #1157: except a copy running from a mounted disk image or from
    // macOS App Translocation. Such a pin dies when the image is ejected, and a
    // translocated path changes between launches, so it would fail every hook
    // with `not found` and be rewritten on every launch. Nothing is written,
    // and the daemon tells the user to move the app (`EphemeralLocation`).
    // Temporary directories are NOT refused here: a scratch copy that is the
    // only deck on the machine is still pinned (`hooks/install/008`). Only this
    // last resort refuses: an installed `~/.local/bin` or `$PATH` name is
    // pinned by that name at the steps above even when it points into such a
    // location, and a pin that dies with it is repaired when another copy
    // next starts.
    if is_mounted_or_translocated(&absolute) {
        return Err(format!(
            "refusing to write `{}` into {}: it is running from a mounted disk image or a \
             temporary App Translocation location, so the path stops working when the image is \
             ejected or the app is relaunched. {MOVE_TO_APPLICATIONS_ADVICE}",
            absolute.display(),
            purpose.target()
        ));
    }
    // Issue #732: the last resort is held to the same trust policy as every
    // other step, and here failing it is a refusal rather than a skip. The
    // binary the user is running is no exemption: they started it once, while
    // a pin runs it at every hook from now on, so a path another account can
    // rewrite would turn one launch into a standing foothold.
    let last_resort = !is_build_artifact_path(&absolute) && is_executable_file(&absolute);
    if last_resort && let Some(reason) = untrusted_writer(&absolute, writers) {
        return Err(format!(
            "refusing to write `{}` into {}: {reason}, and {}, so it must be a file only \
             {ONLY_TRUSTED_WRITERS} can change.{} {}",
            absolute.display(),
            purpose.target(),
            purpose.runner(),
            passed_over_note(&passed_over.borrow(), Some(&absolute)),
            trust_repair_advice(&installed, purpose)
        ));
    }
    if last_resort && let Some(path) = durable_path_string(&absolute) {
        // Not silent: "silently" is half of what issue #1140 is about, and this
        // is the one branch that persists a path the resolver cannot vouch for.
        tracing::warn!(
            "pinning `{path}` into {} as a last resort: it is not an installed dot-agent-deck \
             (neither `{}` nor any absolute `$PATH` entry holds one the deck can use), so it \
             will stop working if that file is removed.{} {}",
            purpose.target(),
            installed.display(),
            passed_over_note(&passed_over.borrow(), None),
            repair_advice(&installed, purpose)
        );
        return resolved(path, ResolutionArm::LastResort);
    }

    Err(format!(
        "refusing to write `{}` into {}: {}. No durable dot-agent-deck was found at `{}` or on \
         `$PATH`, and {}.{} {}",
        absolute.display(),
        purpose.target(),
        rejection_reason(&absolute),
        installed.display(),
        purpose.worse_than(),
        passed_over_note(&passed_over.borrow(), None),
        repair_advice(&installed, purpose)
    ))
}

/// The sentence naming the candidates the trust policy passed over (issue
/// #732), leaving out `except` — the path a message already names — or nothing
/// when none remain. Leads with a space so it can sit between two sentences of
/// a message.
fn passed_over_note(passed_over: &[(PathBuf, String)], except: Option<&Path>) -> String {
    let named: Vec<String> = passed_over
        .iter()
        .filter(|(path, _)| Some(path.as_path()) != except)
        .map(|(path, reason)| format!("`{}` ({reason})", path.display()))
        .collect();
    if named.is_empty() {
        return String::new();
    }
    format!(
        " Passed over because someone other than {TRUSTED_WRITERS} can change them: {}.",
        named.join("; ")
    )
}

/// The actionable half of a trust refusal (issue #732): what to fix, and the
/// install that sidesteps it.
#[cfg(not(windows))]
fn trust_repair_advice(installed: &Path, purpose: PinPurpose) -> String {
    format!(
        "Make the file and every directory above it owned by you or root and writable by no one \
         else (`chmod go-w`), or install the deck to `{}` — then run `{}`.",
        installed.display(),
        purpose.command()
    )
}

/// [`trust_repair_advice`] on Windows, where the judge is owners and DACLs
/// rather than mode bits (PRD #164).
#[cfg(windows)]
fn trust_repair_advice(installed: &Path, purpose: PinPurpose) -> String {
    format!(
        "Keep the deck on a local disk in a folder only you and administrators can change, such \
         as your user profile (a Scoop install without `--global`), or install it to `{}` — then \
         run `{}`.",
        installed.display(),
        purpose.command()
    )
}

/// Who a trust refusal says may change a pinned binary (issue #732; PRD #164
/// on Windows), so the message names the policy the judge applied.
#[cfg(not(windows))]
const TRUSTED_WRITERS: &str = "you or root";
#[cfg(windows)]
const TRUSTED_WRITERS: &str = "you, SYSTEM or administrators";
/// [`TRUSTED_WRITERS`] after "only".
#[cfg(not(windows))]
const ONLY_TRUSTED_WRITERS: &str = "you and root";
#[cfg(windows)]
const ONLY_TRUSTED_WRITERS: &str = "you, SYSTEM and administrators";

/// The file the running binary canonically is (issue #1637): what takeover
/// eligibility checks beside the installed name, so an installed link to a
/// scratch copy is not mistaken for an install. Through
/// `effective_current_exe`, so the e2e harness's binary copy answers for
/// itself. `None` when it cannot be resolved.
pub fn running_binary_target() -> Option<PathBuf> {
    effective_current_exe()
        .ok()
        .and_then(|exe| std::fs::canonicalize(exe).ok())
}

/// What a user whose deck runs from a disk image or a translocated location
/// does about it (issue #1157). Shared by the resolver's refusal and the
/// notice both clients show.
pub const MOVE_TO_APPLICATIONS_ADVICE: &str =
    "Move DOT Deck (Agent Deck.app) to /Applications and reopen it to turn agent hooks on.";

/// Whether `path` runs from a macOS location that does not survive (issue
/// #1157): a mounted volume (`/Volumes/<name>/…`, where a `.dmg` mounts) or an
/// App Translocation copy (a path with an `AppTranslocation` component, where
/// macOS runs a quarantined app it has not moved). Purely lexical, so it is
/// decided the same way on every platform.
pub fn is_mounted_or_translocated(path: &Path) -> bool {
    let mut components = path.components();
    let mounted = matches!(components.next(), Some(std::path::Component::RootDir))
        && components.next() == Some(std::path::Component::Normal("Volumes".as_ref()))
        && matches!(components.next(), Some(std::path::Component::Normal(_)))
        && components.next().is_some();
    mounted
        || path
            .components()
            .any(|c| c == std::path::Component::Normal("AppTranslocation".as_ref()))
}

/// Whether `path` is somewhere a copy of the deck is known not to stay (issue
/// #1637): under the temp directory, `/tmp` or `/var/tmp`, or
/// [`is_mounted_or_translocated`]. Lexical, like
/// [`is_installed_location`]. A copy there never takes over another install's
/// hooks, because those hooks would stop working once the directory is
/// cleaned, the image ejected or the app relaunched.
pub fn is_known_ephemeral(path: &Path) -> bool {
    if is_mounted_or_translocated(path) {
        return true;
    }
    let temp = std::env::temp_dir();
    let mut roots = vec![
        temp.clone(),
        PathBuf::from("/tmp"),
        PathBuf::from("/var/tmp"),
        PathBuf::from("/private/tmp"),
        PathBuf::from("/private/var/tmp"),
    ];
    if let Ok(canonical) = std::fs::canonicalize(&temp) {
        roots.push(canonical);
    }
    roots.iter().any(|root| path.starts_with(root))
}

/// Why `exe` was not usable as the written path, for the refusal message.
///
/// Deliberately still the two cases it always had, and issue #1140 did not add
/// a third: "not installed" never reaches here, because step 3 above uses such
/// a path rather than refusing it. The only ways to arrive are a cargo artifact
/// and a `current_exe()` that is not a usable absolute executable file at all.
fn rejection_reason(exe: &Path) -> String {
    if is_build_artifact_path(exe) {
        "it is a cargo build artifact — gitignored, removed by `cargo clean`, and gone the \
         moment its worktree is pruned"
            .to_string()
    } else {
        "it is not a usable absolute path to an executable file".to_string()
    }
}

/// The actionable half of every refusal message: what the operator can do.
fn repair_advice(installed: &Path, purpose: PinPurpose) -> String {
    format!(
        "Install the deck to a durable location — `cargo install --path .`, or copy the binary to \
         `{}` — or put `dot-agent-deck` on your `PATH`, then run `{}`.",
        installed.display(),
        purpose.command()
    )
}

/// The cargo profile directory (`target/<profile>`) whose test harness
/// binaries `dir` holds, going by the path alone, or `None` when `dir` is not
/// shaped like such a directory. Cargo 1.100 moved them from
/// `<profile>/deps/` to `<profile>/build/<package>/<16 hex digits>/out/`, one
/// directory per build; both are read. Cargo does not promise either.
pub(crate) fn cargo_harness_profile_dir(dir: &Path) -> Option<&Path> {
    let named = |dir: &Path, name: &str| dir.file_name() == Some(std::ffi::OsStr::new(name));
    if named(dir, "deps") {
        return dir.parent();
    }
    let unit = dir.parent().filter(|_| named(dir, "out"))?;
    let hashed = unit
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(is_cargo_unit_hash);
    let build = unit.parent().filter(|_| hashed)?.parent()?;
    build.parent().filter(|_| named(build, "build"))
}

/// Whether `text` is shaped like cargo's metadata hash: 16 hex digits.
fn is_cargo_unit_hash(text: &str) -> bool {
    text.len() == 16 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Whether `exe` is a cargo test harness rather than the deck: it lives where
/// cargo puts one ([`cargo_harness_profile_dir`]) AND its file stem ends in
/// cargo's `-<16 hex digits>` metadata hash (`dot_agent_deck-3f…`). Both are
/// required, so a real deck that merely sits in a directory called `deps` is
/// not mistaken for one.
/// Shared by [`crate::wrap`]'s wrapper rewrite and
/// [`crate::enter_verified`]'s trampoline, which both need the deck cargo
/// built beside a harness instead (issue #533, issue #1396).
pub(crate) fn is_cargo_test_harness(exe: &Path) -> bool {
    exe.parent().and_then(cargo_harness_profile_dir).is_some()
        && exe
            .file_stem()
            .and_then(|stem| stem.to_str())
            .and_then(|stem| stem.rsplit_once('-'))
            .is_some_and(|(_, hash)| is_cargo_unit_hash(hash))
}

/// The file name step 2a and 2b look for: the crate's own package name plus the
/// platform's executable suffix (`.exe` on Windows, empty elsewhere).
///
/// Deliberately [`DEFAULT_BINARY_NAME`] rather than `current_exe()`'s own file
/// name. The two differ only for a deck renamed on disk, and there the
/// question this function answers is "where is the *installed* deck", whose
/// answer is the name `remote.rs` and every install path already use. A
/// renamed build looking for a renamed install would find nothing on the one
/// machine layout the project actually ships.
///
/// `wrap.rs` reuses it for the co-located cargo build its wrapper rewrite looks
/// for beside a test harness, which cargo names after the package too.
pub(crate) fn durable_binary_file_name() -> String {
    format!("{DEFAULT_BINARY_NAME}{}", std::env::consts::EXE_SUFFIX)
}

/// `path` as an owned string, but only when it satisfies the contract
/// [`durable_binary_path`] promises: absolute, and spellable as UTF-8 (every
/// consumer interpolates it into a text config file). Anything else yields
/// `None`, so the invariant is true by construction rather than by assumption
/// about what shapes `current_exe()` and `$HOME` can take.
fn durable_path_string(path: &Path) -> Option<String> {
    if !path.is_absolute() {
        return None;
    }
    path.to_str().map(str::to_string)
}

/// Whether `path` is cargo build output: it runs through a path **component**
/// `debug` or `release` whose immediate parent component is `target`, or it
/// sits directly in a cargo profile directory of any name (below).
///
/// Component-wise, not a substring search, and that is load-bearing rather
/// than fastidious. `path.contains("target/debug")` would also catch a user
/// whose home directory is literally named `target`, a deck kept under
/// `/opt/target/release-notes/`, or (on Windows) miss the same shapes because
/// the separator is `\`. Matching components makes the test mean what it says
/// on both platforms.
///
/// **A custom target directory is recognised by what cargo puts beside the
/// binary, not by its name** (PRD #1487). `CARGO_TARGET_DIR` puts artifacts at
/// `<dir>/debug/…`, whose `debug` has no `target` parent, and the component
/// test alone treated such a build as durable — on a `$PATH` entry it even
/// outranked a real install, and its path went into the operator's real Codex
/// hooks. A cargo profile directory, whatever the target dir is called and
/// whatever the profile or `--target` triple, holds cargo's own `.cargo-lock`
/// beside the binaries, and before cargo 1.100 also `.fingerprint/` and `deps/`
/// directories ([`is_cargo_output_dir`]); an install directory
/// (`~/.local/bin`, `/usr/local/bin`, a Homebrew keg, `~/.cargo/bin`, which
/// `cargo install` copies into) holds none of them. A
/// compile-time provenance stamp was the alternative and cannot answer this:
/// every deck binary is cargo output, and the question is whether this copy is
/// still sitting in the build tree, which only its location can say.
///
/// Widening the name test instead — "any `debug` or `release` component" —
/// would reject legitimate install prefixes, and still miss a renamed profile.
pub(crate) fn is_build_artifact_path(path: &Path) -> bool {
    is_default_target_layout(path) || path.parent().is_some_and(is_cargo_output_dir)
}

/// Whether `dir` is a cargo profile output directory (`<target-dir>/<profile>`,
/// or the directory in it where test binaries live,
/// [`cargo_harness_profile_dir`]): the profile directory holds cargo's
/// `.cargo-lock` file, or both the `.fingerprint/` and `deps/` directories
/// cargo made there before 1.100. A filesystem probe, so a directory that does
/// not exist is not one.
pub(crate) fn is_cargo_output_dir(dir: &Path) -> bool {
    let holds_cargo_layout = |profile: &Path| {
        profile.join(".cargo-lock").is_file()
            || (profile.join(".fingerprint").is_dir() && profile.join("deps").is_dir())
    };
    holds_cargo_layout(dir) || cargo_harness_profile_dir(dir).is_some_and(holds_cargo_layout)
}

/// The component half of [`is_build_artifact_path`]: `target/debug` or
/// `target/release` anywhere in `path`.
fn is_default_target_layout(path: &Path) -> bool {
    use std::ffi::OsStr;
    use std::path::Component;

    let mut parent: Option<&OsStr> = None;
    for component in path.components() {
        let Component::Normal(name) = component else {
            parent = None;
            continue;
        };
        if parent == Some(OsStr::new("target"))
            && matches!(name.to_str(), Some("debug" | "release"))
        {
            return true;
        }
        parent = Some(name);
    }
    false
}

/// Whether `exe` sits where an **installed** `dot-agent-deck` sits: directly in
/// the canonical `<home>/.local/bin` install target, or directly in a directory
/// named by an absolute, non-artifact entry of a `$PATH`-shaped value.
///
/// This is the definition [`durable_binary_path`]'s steps 2a and 2b already
/// search by, lifted out so step 1 can be held to it as well (issue #1140). It
/// asks about the **location only**. It does not re-check the executable bit —
/// step 1's own conjunction does that — nor who can write there, which is
/// [`untrusted_writer`]'s question (issue #732), asked by step 1 beside this.
///
/// Directories are compared **lexically** — [`std::path::absolute`] on both
/// sides, never `canonicalize`. Resolving symlinks here would undo the property
/// step 2a depends on (a `~/.local/bin` name pointing into a worktree is a
/// durable *name*, which is the whole reason 2a is not canonicalized either).
/// Lexical comparison errs toward `false`, which is the harmless direction: a
/// `$PATH` entry spelled through a symlinked directory does not match here, and
/// the resolver falls through to 2b, which walks `$PATH` for that same name
/// under the same trust policy.
fn is_installed_location(exe: &Path, home: &Path, path_value: Option<&std::ffi::OsStr>) -> bool {
    let Some(parent) = exe.parent() else {
        return false;
    };
    let parent = lexical_absolute(parent);

    if lexical_absolute(&home.join(".local").join("bin")) == parent {
        return true;
    }

    path_value.is_some_and(|value| {
        std::env::split_paths(value)
            .filter(|dir| !is_untrustworthy_path_entry(dir))
            .any(|dir| {
                !is_build_artifact_path(&dir)
                    && !is_cargo_output_dir(&dir)
                    && lexical_absolute(&dir) == parent
            })
    })
}

/// `path` made absolute against the process cwd, lexically — the one spelling
/// [`is_installed_location`] compares directories by, so that a trailing
/// separator or a `.` component in a `$PATH` entry does not decide the answer.
/// Falls back to the path as given when even that fails, which keeps the
/// comparison total rather than introducing a third outcome.
fn lexical_absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

/// The first `name` reachable through an absolute, non-artifact entry of a
/// `$PATH`-shaped value, as an absolute path — step 2b of
/// [`durable_binary_path`]. Pure over its `path` argument (no environment
/// read), so it is unit-testable with a synthetic `$PATH` value.
///
/// This is deliberately NOT a reproduction of a shell's lookup, where the first
/// match wins even through an empty or relative entry. Nothing is being
/// predicted about a shell here: the goal is simply to find a durable absolute
/// location, so an untrustworthy entry (which no
/// absolute path can be built from — [`is_untrustworthy_path_entry`]) and a
/// build-artifact candidate (which is exactly what this whole resolver
/// refuses, and `$PATH` entries pointing into `target/debug` are routine on a
/// developer's machine) are both **skipped** and the walk continues. A
/// candidate `trusted` refuses — the resolver passes the issue #732 policy,
/// [`untrusted_writer`] — is skipped the same way.
fn first_durable_path_match(
    path: &std::ffi::OsStr,
    name: &str,
    mut trusted: impl FnMut(&Path) -> bool,
) -> Option<PathBuf> {
    std::env::split_paths(path)
        .filter(|dir| !is_untrustworthy_path_entry(dir))
        .map(|dir| dir.join(name))
        .find(|candidate| {
            !is_build_artifact_path(candidate)
                && is_executable_file(candidate)
                && trusted(candidate)
        })
}

/// `current_exe()`, or — only under the `e2e` feature, and only once
/// [`set_test_current_exe_override`] has been called — the injected test
/// override. [`spawn_inprocess_daemon`]'s test harness (`tests/common/lib.rs`)
/// calls the setter with the built deck binary — a link to
/// `env!("CARGO_BIN_EXE_dot-agent-deck")` outside the checkout — before driving
/// `handle_delegate`, because a `handle_delegate` run entirely in-process
/// makes the CALLING process the libtest binary, not the deck — so without
/// this override [`binary_name`] would (correctly, for that process) name the
/// libtest binary's own path, and an agent told to run it hits libtest's CLI parser
/// instead of the deck's (issue prageethw/dot-agent-deck#253 round-4 verification, finding 1).
///
/// This mechanism is gated behind the `e2e` Cargo feature rather than a
/// runtime env var — Greptile's P2 on this issue's round 2 was exactly that a
/// prior env-var seam (`DOT_AGENT_DECK_TEST_BINARY_ON_PATH`) stayed
/// "production-active": present, and consultable, in every build. Gating on
/// `e2e` instead means the override, the setter, and this indirection do not
/// exist in the compiled artifact at all for a release build or even a plain
/// `cargo test-fast` run (`e2e` is off for both) — there is no code path for
/// production to accidentally take, because there is no code.
#[cfg(feature = "e2e")]
fn effective_current_exe() -> std::io::Result<PathBuf> {
    match TEST_CURRENT_EXE_OVERRIDE.get() {
        Some(path) => Ok(path.clone()),
        None => std::env::current_exe(),
    }
}

#[cfg(not(feature = "e2e"))]
fn effective_current_exe() -> std::io::Result<PathBuf> {
    std::env::current_exe()
}

/// Backing store for [`set_test_current_exe_override`]. A plain [`OnceLock`]
/// is enough: every call site within a given test process passes the same
/// path (the harness's one per-process link to the built deck), so a second
/// `set` call — if it ever happens — is safely redundant, not a race.
/// `cargo nextest` gives each test its own process, so a value set here can
/// never leak into a different test's process.
///
/// [`OnceLock`]: std::sync::OnceLock
#[cfg(feature = "e2e")]
static TEST_CURRENT_EXE_OVERRIDE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Test-only: make [`binary_name`] resolve as though `current_exe()` were
/// `path`, for the remainder of this process. Exists only under the `e2e`
/// feature (see [`effective_current_exe`]) and nothing under `src/` calls
/// it — only the e2e test harness does, from `spawn_inprocess_daemon()`.
#[cfg(feature = "e2e")]
pub fn set_test_current_exe_override(path: PathBuf) {
    let _ = TEST_CURRENT_EXE_OVERRIDE.set(path);
}

/// Pure seam behind [`binary_name`], taking `current_exe()`'s result as an
/// argument so the malformed-input fallback ([`delegate/018`]) and the
/// absolute-path spelling are unit-testable with a synthetic executable path,
/// without needing a real unusable `current_exe()`.
fn resolve_binary_name(current_exe: std::io::Result<PathBuf>) -> String {
    let Some(path_str) = resolve_executable_path(current_exe) else {
        return DEFAULT_BINARY_NAME.to_string();
    };
    let path_str = path_str.as_str();
    if !is_prose_safe_path(path_str) {
        // Not silent: the bare name this falls back to is resolved through the
        // agent's own `$PATH`, which is the #549 exposure, so the operator has
        // to be able to find out why their generated instructions carry it.
        tracing::warn!(
            path = ?path_str,
            "the running deck's path contains a backtick or a control character, which would \
             break the generated agent instructions it is written into; naming the deck as \
             `{DEFAULT_BINARY_NAME}` instead, which an agent resolves through its own PATH. \
             Move the deck to a path without those characters."
        );
        return DEFAULT_BINARY_NAME.to_string();
    }
    posix_command_word(path_str, cfg!(windows)).unwrap_or_else(|| DEFAULT_BINARY_NAME.to_string())
}

/// Pure seam behind [`executable_path`] and the first half of
/// [`resolve_binary_name`]: `current_exe()`'s result as an absolute UTF-8 path
/// with Linux's ` (deleted)` suffix dropped, or `None` when it is unusable (an
/// error, no file name, not valid UTF-8, or not absolutisable).
fn resolve_executable_path(current_exe: std::io::Result<PathBuf>) -> Option<String> {
    let path = current_exe.ok()?;
    // A path with no usable file name is not a path to an executable, so it is
    // treated as unusable rather than spelled.
    path.file_name().and_then(|name| name.to_str())?;
    // Issue #560: absolutise BEFORE quoting. `current_exe()` is only
    // guaranteed absolute on Linux (`/proc/self/exe`); on macOS it reports the
    // invocation path, so this is where a relative `./target/release/…` would
    // otherwise reach the generated command word. Purely lexical plus the cwd,
    // and deliberately not `canonicalize` — see [`binary_name`]'s doc.
    let absolute = std::path::absolute(&path).ok()?;
    absolute
        .to_str()
        .map(|path_str| strip_replaced_binary_suffix(path_str).to_string())
}

/// The running deck's own absolute path, UNQUOTED — for a consumer that execs
/// it as argv rather than typing it into a shell, which is what the Pi
/// extension does with [`DOT_AGENT_DECK_EXE`] (issue #1385). [`binary_name`]
/// is the same file spelled as a POSIX command word, and quoting that for a
/// shell would name a different file when handed to `execve` as-is.
///
/// `None` exactly where [`binary_name`] would fall back to the bare name for a
/// reason other than prose safety: an argv consumer does not embed the path in
/// text, so a backtick or control character does not disqualify it here.
pub fn executable_path() -> Option<String> {
    resolve_executable_path(effective_current_exe())
}

/// The environment variable every spawned agent receives holding
/// [`executable_path`] — the deck that spawned it (issue #1385). The bundled Pi
/// extension (`pi-extension/src/orchestrator.ts`) execs `delegate`,
/// `work-done`, `agent-event` and `get-seed` through it instead of the bare
/// name, which Pi's own `$PATH` could resolve to a different `dot-agent-deck`
/// (the #549 exposure). The extension falls back to the bare name when it is
/// absent, so an older deck that does not set it still works.
pub const DOT_AGENT_DECK_EXE: &str = "DOT_AGENT_DECK_EXE";

/// The environment variable the deck's hook commands and bundled plugins honour
/// in place of the executable they name (PRD #1497): set to an **absolute**
/// path, an agent's hooks run that binary; unset, empty or anything else, they
/// run the installed one exactly as before. The sandbox behind `task run-all`
/// (`scripts/sandbox-run.sh`) exports it, so an agent there reports through
/// the build under test while sessions outside it keep the installed release.
///
/// **It is executable-selection authority**: whoever sets it in an agent's
/// environment chooses the program that agent's hooks run. That is why a
/// relative or bare value is ignored rather than honoured — `deck-hook` would
/// run the first such file on the agent's `$PATH` and `./x` one relative to the
/// agent's working directory, the PATH/cwd-dependent execution issue #536
/// removed from the deck's hook commands. The value is used verbatim: no
/// trimming, so whitespace in front of a path makes it relative too.
///
/// Unlike [`DOT_AGENT_DECK_EXE`], the deck never sets it: it is an operator's
/// override, read by [`HOOK_BIN_OVERRIDE_PREFIX`] in the Claude
/// Code and Codex hook commands, by the OpenCode plugin and by the Pi
/// extension, which all apply the same absolute-only rule. On Windows no hook
/// command carries that prefix, and the installed binary applies the rule when
/// a hook starts it ([`crate::hook_override`]).
pub const DOT_AGENT_DECK_BIN: &str = "DOT_AGENT_DECK_BIN";

/// What a POSIX-dialect hook command the deck writes opens with (PRD #1497),
/// honouring [`DOT_AGENT_DECK_BIN`]: it goes ahead of the shell-quoted
/// installed executable, which becomes the inner shell's `$0`, so the whole
/// command reads `<this><installed> hook --agent <agent>`.
///
/// The script runs the variable's binary only when its value starts with `/`,
/// and `$0`, the installed path, otherwise — unset, empty, bare or relative
/// (see [`DOT_AGENT_DECK_BIN`] for why). It is a fixed literal: nothing the
/// deck or the user supplies is spliced into it, and it holds no `'` and no
/// `\`, the two bytes fish treats specially inside single quotes.
///
/// A `/bin/sh -c` wrapper rather than a bare `${DOT_AGENT_DECK_BIN:-…}` word,
/// for two reasons:
///
/// - **The outer shell is not always POSIX.** Codex runs a hook through
///   `$SHELL -lc` (`agent_hook_config::HookShell::Native`), and fish rejects
///   `${…}`, so a bare expansion would stop every deck hook for a Codex user
///   whose login shell is fish. sh, bash, zsh and fish all read the
///   single-quoted script literally and pass the arguments through, so only
///   `/bin/sh` expands it. Absolute, so `$PATH` does not choose the
///   interpreter (the issue #536 exposure).
/// - **The command still ends in `<installed> hook --agent <agent>`,** so the
///   parse from the right (`agent_hook_config::command_executable`) recovers
///   the installed path. A deck that predates this form reads the entry the
///   same way, and for an unquoted installed path (no spaces) the last path
///   component is the deck's own name while the whole token names no file, so
///   such a deck treats it as a dead pin of its own and rewrites it to its
///   plain command instead of adding a second entry beside it — measured for
///   the Claude Code installer of 0.45.0, which 0.45.1 left unchanged.
///
/// `exec` keeps the hook payload on the same stdin and makes the hook's exit
/// status the binary's own.
///
/// The installed path after it is single-quoted by [`shell_quote_if_needed`]
/// when it needs quoting, which is safe in sh, bash and zsh for every byte but
/// not in fish for a backslash; the installers refuse such a path rather than
/// write it (`agent_hook_config::ensure_hook_path_is_shell_safe`).
pub const HOOK_BIN_OVERRIDE_PREFIX: &str = "/bin/sh -c 'case \"$DOT_AGENT_DECK_BIN\" in /*) exec \"$DOT_AGENT_DECK_BIN\" \"$@\";; esac; exec \"$0\" \"$@\"' ";

/// The [`HOOK_BIN_OVERRIDE_PREFIX`] an earlier build of PRD #1497 wrote, which
/// honoured any non-empty value of [`DOT_AGENT_DECK_BIN`], relative ones
/// included. Never written any more; recognised on the way back in so an entry
/// carrying it is still the deck's own install, migrated in place by a
/// re-install and removed by an uninstall.
pub const LEGACY_HOOK_BIN_OVERRIDE_PREFIX: &str =
    "/bin/sh -c 'exec \"${DOT_AGENT_DECK_BIN:-$0}\" \"$@\"' ";

/// Whether `path` can be interpolated into the generated **text** — not just
/// the shell — without changing the text around it. Shell quoting makes any
/// byte safe for the shell, but the word is also embedded in Markdown code
/// spans and ```` ```bash ```` fences, and in daemon notices that must stay one
/// line (issue #549 review): a backtick ends an inline code span early, and a
/// control character — a newline above all — can close a fence or split a
/// notice, turning the rest of the path into text an agent reads as prose. No
/// real install path carries either, so such a path is treated as unusable and
/// [`binary_name`] falls back to [`DEFAULT_BINARY_NAME`] rather than emit it.
fn is_prose_safe_path(path: &str) -> bool {
    !path.chars().any(|c| c == '`' || c.is_control())
}

/// `path` without the ` (deleted)` suffix Linux's `/proc/self/exe` appends once
/// the running executable's file has been unlinked — routine when a deck is
/// upgraded or rebuilt while its daemon keeps running (`wrap.rs` meets the same
/// shape). Since issue #549 the emitted command word is ALWAYS the running
/// executable's path, so a long-lived daemon would otherwise tell every worker
/// to run a file named `dot-agent-deck (deleted)` that does not exist. Without
/// the suffix it names the install location, which is where the replacement
/// now sits. Stripped only when `path` itself does not exist, so a real file
/// that happens to carry that name is left alone.
fn strip_replaced_binary_suffix(path: &str) -> &str {
    match path.strip_suffix(" (deleted)") {
        Some(stripped) if !Path::new(path).exists() => stripped,
        _ => path,
    }
}

/// Spell `path` — already absolute — as a command word a **POSIX shell** will
/// execute, or `None` when it has no such spelling. Issue #561.
///
/// `windows_host` says whether `path` is in the Windows dialect. It is a
/// parameter rather than a `#[cfg]` so both branches are unit-testable from
/// any host: neither defect in this function's history could be reproduced on
/// the platform this project is developed on, and a `#[cfg(windows)]` branch
/// would have been type-checked by CI but exercised by nothing. Production
/// passes `cfg!(windows)`, which is a compile-time constant, so the branch
/// costs nothing at runtime.
///
/// POSIX is the target on every platform because that is what the text this
/// word lands in already promises: `state::work_done_footer` and
/// `orchestrator_context::build_orchestrator_context` both fence it in
/// ```` ```bash ```` and the former tells the worker in prose to run it "via
/// Bash". On Windows PowerShell and `cmd.exe` have to run it too
/// ([`any_shell_word`]).
///
/// On a Windows path two things happen before it is quoted:
///
/// - **A verbatim or device path is refused** (`\\?\…`, `\\.\…`). Those
///   prefixes are defined to disable all path normalization, so `/` is *not*
///   accepted as a separator inside them and respelling one changes which
///   file it names. There is no POSIX-shell spelling of such a path, and
///   [`resolve_binary_name`] therefore falls back to [`DEFAULT_BINARY_NAME`]
///   rather than emit a word that would be misparsed — a bare name the
///   agent's `$PATH` may well resolve beats a path that is silently wrong.
/// - **`\` becomes `/`.** Lossless, because `/` is not a legal character in a
///   Windows file name, and necessary rather than cosmetic: a POSIX shell
///   picks pathname-vs-`$PATH`-lookup on whether the word contains at least
///   one `/` (POSIX XCU 2.9.1.1), so a backslash path is looked up in `$PATH`
///   and reported `command not found` no matter how correctly it is quoted.
///   `C:\Users\me\deck.exe`
///   becomes `C:/Users/me/deck.exe`, which needs no quoting at all under
///   `shell_quote_if_needed`'s existing safe set, and `\\server\share\…`
///   becomes `//server/share/…`, which is the UNC spelling MSYS/Cygwin use.
///
/// The final `contains('/')` guard makes "this is a pathname, not a `$PATH`
/// lookup" true by construction rather than by assumption about what shapes
/// `current_exe()` can return.
fn posix_command_word(path: &str, windows_host: bool) -> Option<String> {
    if !windows_host {
        return Some(shell_quote_if_needed(path));
    }
    if path.starts_with(r"\\?\") || path.starts_with(r"\\.\") {
        return None;
    }
    let respelled = path.replace('\\', "/");
    if !respelled.contains('/') {
        return None;
    }
    Some(any_shell_word(&respelled))
}

/// How the text the deck gives an agent on Windows names the deck at `path`:
/// [`binary_name`] for a path of the caller's, for the test that runs it in each
/// of the shells.
#[doc(hidden)]
pub fn windows_agent_command_word(path: &str) -> Option<String> {
    posix_command_word(path, true)
}

/// `respelled`, a Windows path with `/` separators, as a command word Git Bash,
/// PowerShell and `cmd.exe` all run (PRD #2829). An agent's shell on Windows is
/// any of them: Codex's is PowerShell, and Claude Code's is Git Bash, or
/// PowerShell without it. PowerShell takes a word that starts with a quote for a
/// string, and `cmd.exe` knows no single quotes, so the drive stays outside
/// double ones: `C:/"Users/Jo Doe/DOT Deck/dot-agent-deck.exe"`.
///
/// A path with a character Bash or PowerShell expands there (`$`, a backtick)
/// is quoted for a POSIX shell alone, as is one without a root to leave outside.
fn any_shell_word(respelled: &str) -> String {
    let posix = shell_quote_if_needed(respelled);
    let root = match respelled.as_bytes() {
        [drive, b':', b'/', ..] if drive.is_ascii_alphabetic() => 3,
        [b'/', b'/', ..] => 2,
        _ => return posix,
    };
    if posix == respelled && !respelled.contains(',') || powershell_expands(respelled) {
        return posix;
    }
    let (root, rest) = respelled.split_at(root);
    format!("{root}\"{rest}\"")
}

/// `text`, which the deck wrote for an agent with its commands in Bash's
/// spelling, for the shells an agent can have on this host (PRD #2829).
///
/// On Windows a report's or a task's path goes into double quotes, because
/// `cmd.exe` takes a single one for part of the name, and nothing says that the
/// command is one for Bash: Codex runs it in PowerShell. Such a path holds no
/// character that a shell expands. Free text (`--text '<your reply>'`) keeps its
/// single quotes, which Bash and PowerShell read literally.
pub(crate) fn for_agent_shells(text: String) -> String {
    for_agent_shells_on(text, cfg!(windows))
}

/// [`for_agent_shells`] with the host as a parameter, so the Windows arm is
/// asserted from any host.
pub(crate) fn for_agent_shells_on(text: String, windows_host: bool) -> String {
    static QUOTED_PATH: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r#"--task-file '([^'"\n]*)'"#).expect("a valid pattern")
    });
    if !windows_host {
        return text;
    }
    QUOTED_PATH
        .replace_all(&text, r#"--task-file "$1""#)
        .replace("```bash\n", "```\n")
        .replace("command via Bash:", "command in your shell:")
        .replace("whole path single-quoted", "whole path double-quoted")
        .replace("Single-quote the whole path", "Double-quote the whole path")
}

/// Whether `name` is safe to interpolate UNQUOTED into a shell command line —
/// today `wrap.rs`'s wrapper command, which rejects rather than quotes (issue
/// prageethw/dot-agent-deck#253 review F2 / audit F1, where it first gated the
/// bare name [`binary_name`] used to emit before issue #549): a conservative
/// ALLOWLIST rather than a denylist, since the failure mode
/// this guards against is an agent's shell reinterpreting whatever falls
/// outside it. Rejects an empty name, a leading `-` (would be read as a flag
/// by whatever runs the generated line), and anything outside ASCII
/// alphanumerics plus `-`, `_`, `.`, `+` — which also rejects the mundane
/// motivating cases (`dot-agent-deck (1)` from a browser download,
/// `dot-agent-deck copy` from a Finder duplicate) alongside the adversarial
/// ones (`;`, `` ` ``, `$`, a literal newline).
pub(crate) fn is_safe_binary_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'+'))
}

/// Whether `dir` — a single entry from splitting a `$PATH`-shaped value — is
/// one a shell resolves against ITS OWN current directory rather than a fixed
/// location: an empty entry (POSIX shells treat `PATH=a::b` and a leading or
/// trailing `:` as `.`) or an explicitly relative one (`PATH=bin:/usr/bin`).
/// No absolute location can be built from either, because the shell that
/// reads the entry may have a different current directory than this process
/// — which is why [`first_durable_path_match`] skips them.
fn is_untrustworthy_path_entry(dir: &Path) -> bool {
    dir.as_os_str().is_empty() || dir.is_relative()
}

/// Whether `candidate` is a regular file that **this user can actually
/// execute**. Same shape and purpose as `orchestrator_ext::is_executable_file`
/// — `is_file()` alone would accept a same-named regular-but-non-executable
/// file earlier on `$PATH` — but the Unix half asks `access(2)` rather than
/// reading the mode.
///
/// `mode & 0o111 != 0` was the obvious spelling and the wrong question: a file
/// owned by another user with mode `0100` has an exec bit set and is still not
/// executable by us. The resolver would then STOP at that candidate instead of
/// continuing to a usable later one, and persist a hook command that fails with
/// permission denied on every single hook, indefinitely (PRD #381 audit,
/// LOW-2). `access(X_OK)` answers the owner/group/other question the kernel
/// will answer at exec time, and consults ACLs where the filesystem has them.
///
/// `access(2)` tests the REAL uid/gid rather than the effective one. That is
/// the same answer here: the deck is never installed setuid or setgid, so the
/// two are equal in every process this runs in, and `access` is POSIX on every
/// Unix the crate builds for while the effective-uid variants (`eaccess`,
/// `faccessat(…, AT_EACCESS)`) are not uniformly spelled. The
/// [`std::path::Path::is_file`] check stays in front of it because `access`
/// alone would accept a *directory* — every traversable directory answers
/// `X_OK`.
///
/// On non-Unix targets there is no cheap equivalent, so a regular file is
/// accepted.
fn is_executable_file(candidate: &std::path::Path) -> bool {
    if !candidate.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt as _;

        // An interior NUL cannot name a real file, so it cannot be executable.
        let Ok(c_path) = CString::new(candidate.as_os_str().as_bytes()) else {
            return false;
        };
        // SAFETY: `c_path` is a valid NUL-terminated C string that outlives the
        // call, and `access(2)` only reads through the pointer.
        unsafe { libc::access(c_path.as_ptr(), libc::X_OK) == 0 }
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Who may be able to change a path [`durable_binary_path`] pins without that
/// path being refused (issue #732): the current user, root, and the groups
/// whose write permission is tolerated.
///
/// A group is a trusted writer only when every account in it is already one:
///
/// - **gid 0** — `root` on Linux, `wheel` on macOS — whose membership only root
///   arranges.
/// - **the user's private group**: the user's primary group, named after the
///   user, with no other account in it ([`is_private_group`]). This is what
///   every Debian/Ubuntu account gets, under a `umask 002` that makes
///   `~/.local/bin`, `~/.cargo/bin` and the binaries `cargo install` copies
///   there group-writable; refusing it would refuse the default Linux layout.
///   "No other account" is read from the group's member list and from a scan
///   of the accounts whose primary group it is, which sees every account the
///   account database enumerates; one a directory service does not enumerate
///   is not seen.
/// - **`admin`, on macOS**, whose members stock macOS lets `sudo` to root.
///   Homebrew makes its prefix (`/opt/homebrew/bin`, `/usr/local/bin` on
///   Intel) and its kegs group-writable by it, and `/Applications` is too.
///
/// Every other group is not, however few members it has: a shared primary
/// group (`staff` on macOS, `users` on some Linux distributions) is exactly
/// the other-account writer this policy exists to refuse.
#[derive(Clone, Debug)]
#[cfg_attr(not(unix), allow(dead_code))]
struct TrustedWriters {
    uid: u32,
    groups: Vec<u32>,
}

impl TrustedWriters {
    /// The writers this process trusts: its effective user, root, and the
    /// groups described on the type. A lookup that fails trusts fewer groups,
    /// never more.
    #[cfg(unix)]
    fn current() -> Self {
        // SAFETY: `geteuid` has no preconditions and cannot fail.
        let uid = unsafe { libc::geteuid() };
        let mut groups = vec![0];
        if let Some(gid) = private_group(uid) {
            groups.push(gid);
        }
        #[cfg(target_os = "macos")]
        if let Some(gid) = group_id_named(c"admin") {
            groups.push(gid);
        }
        Self { uid, groups }
    }

    /// Off Unix the value is never consulted: Windows judges owners and DACLs
    /// instead ([`untrusted_writer`]'s Windows arm), and elsewhere nothing is
    /// judged.
    #[cfg(not(unix))]
    fn current() -> Self {
        Self {
            uid: 0,
            groups: Vec::new(),
        }
    }
}

/// Why `path` is one someone other than a [`TrustedWriters`] writer could
/// change, or `None` when only trusted writers can (issue #732).
///
/// The path is resolved the way the kernel resolves it at `exec` time, one
/// component at a time, following every symlink (at most 40, as Linux does),
/// and every entry consulted on the way is judged:
///
/// - every entry — directory, symlink, and the final file — must be **owned**
///   by the user or root. An account that plants a file chooses its mode, but
///   not its owner, so this is the check that stops a plant;
/// - every directory, `/` included, and the final file must be writable by no
///   one else: not by the world, and not by a group unless that group is
///   trusted. A writable directory is what lets an account *replace* an entry
///   the user owns, which the owner check alone cannot see. A **sticky**
///   directory is the exception — `/tmp`, `/var/tmp`, Nix's `/nix/store` —
///   because there only an entry's own owner can rename or remove it, and that
///   owner is checked in turn;
/// - a symlink's own mode is not judged: it is `0777` on Linux and nothing
///   consults it. Its *directory* is what decides who can retarget it, and
///   that directory has already been judged on the way in.
///
/// A component that cannot be read is untrusted: the resolver skips such a
/// candidate for the next, which costs nothing when the candidate is fine.
/// Mode bits only — an ACL granting another account write is not seen.
///
/// Mode bits are Unix's; Windows has its own judge below.
#[cfg(unix)]
fn untrusted_writer(path: &Path, writers: &TrustedWriters) -> Option<String> {
    use std::collections::VecDeque;
    use std::ffi::OsString;
    use std::os::unix::fs::MetadataExt as _;
    use std::path::Component;

    const MAX_SYMLINK_HOPS: usize = 40;

    fn push_components(pending: &mut VecDeque<OsString>, path: &Path) {
        let parts: Vec<OsString> = path
            .components()
            .filter_map(|component| match component {
                Component::Normal(name) => Some(name.to_os_string()),
                Component::ParentDir => Some(OsString::from("..")),
                Component::RootDir | Component::CurDir | Component::Prefix(_) => None,
            })
            .collect();
        for part in parts.into_iter().rev() {
            pending.push_front(part);
        }
    }

    if !path.is_absolute() {
        return Some(format!("`{}` is not an absolute path", path.display()));
    }
    let root = PathBuf::from("/");
    let judge = |entry: &Path, meta: &std::fs::Metadata, judge_mode: bool| {
        if meta.uid() != writers.uid && meta.uid() != 0 {
            return Some(format!(
                "`{}` belongs to another account (uid {})",
                entry.display(),
                meta.uid()
            ));
        }
        if !judge_mode {
            return None;
        }
        let mode = meta.mode();
        let sticky_dir = meta.is_dir() && mode & 0o1000 != 0;
        if sticky_dir {
            None
        } else if mode & 0o002 != 0 {
            Some(format!(
                "`{}` is writable by every account",
                entry.display()
            ))
        } else if mode & 0o020 != 0 && !writers.groups.contains(&meta.gid()) {
            Some(format!(
                "`{}` is writable by group {}, which is not known to hold only you and root",
                entry.display(),
                group_label(meta.gid())
            ))
        } else {
            None
        }
    };

    let mut current = root.clone();
    match std::fs::metadata(&root) {
        Ok(meta) => {
            if let Some(reason) = judge(&root, &meta, true) {
                return Some(reason);
            }
        }
        Err(e) => return Some(format!("`/` cannot be read ({e})")),
    }
    let mut pending = VecDeque::new();
    push_components(&mut pending, path);
    let mut hops = 0;
    while let Some(name) = pending.pop_front() {
        if name == ".." {
            // `current` holds no symlink, so its lexical parent is its real one.
            current.pop();
            continue;
        }
        let entry = current.join(&name);
        let meta = match std::fs::symlink_metadata(&entry) {
            Ok(meta) => meta,
            Err(e) => return Some(format!("`{}` cannot be read ({e})", entry.display())),
        };
        if meta.file_type().is_symlink() {
            if let Some(reason) = judge(&entry, &meta, false) {
                return Some(reason);
            }
            hops += 1;
            if hops > MAX_SYMLINK_HOPS {
                return Some(format!(
                    "`{}` goes through too many symlinks",
                    path.display()
                ));
            }
            let target = match std::fs::read_link(&entry) {
                Ok(target) => target,
                Err(e) => return Some(format!("`{}` cannot be read ({e})", entry.display())),
            };
            if target.is_absolute() {
                current = root.clone();
            }
            push_components(&mut pending, &target);
            continue;
        }
        if let Some(reason) = judge(&entry, &meta, true) {
            return Some(reason);
        }
        if pending.is_empty() {
            return None;
        }
        if !meta.is_dir() {
            return Some(format!("`{}` is not a directory", entry.display()));
        }
        current = entry;
    }
    Some(format!("`{}` does not name a file", path.display()))
}

/// The Windows counterpart (PRD #164): who besides the user, SYSTEM,
/// Administrators and TrustedInstaller could change what running `path` runs,
/// judged by owners and DACLs along the whole path
/// ([`crate::platform::fsperm::untrusted_path_writer`], the same judge
/// `daemon install` puts its logon task's program to). `writers` is a Unix
/// notion and is not consulted.
#[cfg(windows)]
fn untrusted_writer(path: &Path, _writers: &TrustedWriters) -> Option<String> {
    untrusted_program_writer(path, crate::platform::fsperm::untrusted_path_writer)
}

/// Why someone `untrusted` names could change what running the program at
/// `path` runs: the file itself and the folders leading to it, and, for a
/// Scoop shim (a `<name>.shim` beside it), that file and the program it names.
/// `None` when `untrusted` finds no such writer for any of them.
///
/// The Windows judge both `daemon install`'s logon task and the agent hook
/// installers' pin ([`untrusted_writer`]) go through (PRD #164), with
/// `untrusted` injected so the shim half is tested on every platform. A shim
/// that cannot be read, or that names no program, is refused: what it starts
/// is then unknown.
pub(crate) fn untrusted_program_writer(
    path: &Path,
    untrusted: impl Fn(&Path) -> Option<String>,
) -> Option<String> {
    if let Some(reason) = untrusted(path) {
        return Some(reason);
    }
    let shim = path.with_extension("shim");
    let text = match std::fs::read_to_string(&shim) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(e) => return Some(format!("`{}` cannot be read ({e})", shim.display())),
    };
    if let Some(reason) = untrusted(&shim) {
        return Some(reason);
    }
    match shim_target(&text) {
        Some(target) => untrusted(&target),
        None => Some(format!("`{}` names no program", shim.display())),
    }
}

/// The program behind the Scoop shim at `path`, when it lies in the app's
/// `current` folder, whose path stays the same across updates; `path` itself
/// otherwise.
///
/// For a program that runs as long as the daemon does (PRD #2828): a shim
/// waits for what it starts, holding a console window open the whole time, and
/// closing that window ends what the shim started. A shim that names a
/// version's folder (Scoop's `no_junction` setting) is kept, because that path
/// is gone after an update.
pub(crate) fn behind_scoop_shim(path: &Path) -> PathBuf {
    std::fs::read_to_string(path.with_extension("shim"))
        .ok()
        .and_then(|shim| shim_target(&shim))
        .filter(|target| {
            // Split by hand: a Windows path is one component on Unix, where
            // the tests run too.
            let target = target.to_string_lossy();
            let folder = target.rsplit(['\\', '/']).nth(1);
            folder.is_some_and(|folder| folder.eq_ignore_ascii_case("current"))
        })
        .unwrap_or_else(|| path.to_path_buf())
}

/// The program a Scoop shim starts: `path = "…"` in the `.shim` file beside it.
pub(crate) fn shim_target(shim: &str) -> Option<PathBuf> {
    shim.trim_start_matches('\u{feff}')
        .lines()
        .find_map(|line| {
            let (key, value) = line.split_once('=')?;
            key.trim()
                .eq_ignore_ascii_case("path")
                .then(|| PathBuf::from(value.trim().trim_matches('"')))
        })
}

/// Neither Unix nor Windows: no judge exists, so nothing is refused.
#[cfg(not(any(unix, windows)))]
fn untrusted_writer(_path: &Path, _writers: &TrustedWriters) -> Option<String> {
    None
}

/// `gid`'s name for a message, or the number when it has none. Also used
/// outside this module by the strict config writer's folder check
/// (`config::folder_mode_refusal`) and its tests.
#[cfg(unix)]
pub(crate) fn group_label(gid: u32) -> String {
    group_record(gid)
        .map(|(name, _)| format!("`{}`", String::from_utf8_lossy(&name)))
        .unwrap_or_else(|| gid.to_string())
}

/// The user's private group (see [`TrustedWriters`]): `uid`'s primary gid, when
/// [`is_private_group`] says so. `None` when it does not, or when a lookup
/// fails.
#[cfg(unix)]
fn private_group(uid: u32) -> Option<u32> {
    let (user, gid) = user_record(uid)?;
    let (group, members) = group_record(gid)?;
    // The cheap checks first: most groups fail on the name, and the account
    // scan is then never run.
    if !is_private_group(&user, uid, &group, &members, &[]) {
        return None;
    }
    is_private_group(
        &user,
        uid,
        &group,
        &members,
        &accounts_with_primary_group(gid)?,
    )
    .then_some(gid)
}

/// The effective user's private group ([`private_group`] of `geteuid`): the
/// one group whose write permission a directory that only this account may
/// change can carry, under the same policy [`TrustedWriters`] states. Its
/// caller outside this module: the dispatched-task save's check of the
/// worktree root (`orchestrator_context::open_held_context_dir`, PRD #1790).
#[cfg(unix)]
pub(crate) fn effective_private_group() -> Option<u32> {
    // SAFETY: `geteuid` has no preconditions and cannot fail.
    private_group(unsafe { libc::geteuid() })
}

/// Whether a group is the private group of the account `user` (`uid`): it
/// carries the account's name, no supplementary member (`supplementary`, from
/// `getgrgid`) but the account, and no account but it and root has it as a
/// primary group (`primary_uids`). The last term is there because `getgrgid`'s
/// member list omits accounts whose *primary* group it is, so a group can look
/// private from the member list alone while another account writes as it.
/// Pure, so the decision is testable without the box's account database.
#[cfg(unix)]
fn is_private_group(
    user: &[u8],
    uid: u32,
    group: &[u8],
    supplementary: &[Vec<u8>],
    primary_uids: &[u32],
) -> bool {
    group == user
        && supplementary.iter().all(|member| member.as_slice() == user)
        && primary_uids.iter().all(|&other| other == uid || other == 0)
}

/// The uid of every account the account database enumerates whose primary
/// group is `gid`. An account a directory service does not enumerate (LDAP or
/// SSSD with enumeration off, the usual default) is not seen. `None` when the
/// scan fails part-way: `getpwent` answers null both at the end of the list
/// and on an error, and only `errno` tells them apart, so a null with an
/// `errno` other than none or `ENOENT` (which glibc's backends can leave at
/// the end) is a failure, and a list cut short by one is not answered as
/// though it were whole.
#[cfg(unix)]
fn accounts_with_primary_group(gid: u32) -> Option<Vec<u32>> {
    // `getpwent` walks one process-wide cursor, so this crate's callers take
    // turns on it; nothing else in the crate enumerates accounts.
    static ENUMERATION: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _turn = ENUMERATION
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut uids = Vec::new();
    // SAFETY: `setpwent`/`endpwent` take no arguments. Each non-null record
    // `getpwent` returns is valid until the next call, and is read before it.
    let complete = unsafe {
        libc::setpwent();
        let complete = loop {
            clear_errno();
            let entry = libc::getpwent();
            if entry.is_null() {
                let errno = std::io::Error::last_os_error().raw_os_error();
                break matches!(errno, None | Some(0) | Some(libc::ENOENT));
            }
            if (*entry).pw_gid == gid {
                uids.push((*entry).pw_uid);
            }
        };
        libc::endpwent();
        complete
    };
    complete.then_some(uids)
}

/// Set this thread's `errno` to 0, so a call that reports an error only
/// through it can be told apart from one that succeeded.
#[cfg(unix)]
fn clear_errno() {
    // SAFETY: each returns this thread's `errno`, which is writable.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    unsafe {
        *libc::__errno_location() = 0
    };
    // SAFETY: as above.
    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "freebsd"))]
    unsafe {
        *libc::__error() = 0
    };
}

/// Run one `get*_r` lookup with a buffer that grows on `ERANGE`. `call` returns
/// the lookup's own error number as `Err`, `Ok(None)` for "no such entry".
#[cfg(unix)]
fn reentrant_lookup<T>(
    mut call: impl FnMut(&mut [libc::c_char]) -> Result<Option<T>, libc::c_int>,
) -> Option<T> {
    let mut size = 1024;
    loop {
        let mut buf = vec![0 as libc::c_char; size];
        match call(&mut buf) {
            Ok(found) => return found,
            Err(libc::ERANGE) if size < 1 << 20 => size *= 4,
            Err(_) => return None,
        }
    }
}

/// `uid`'s home directory from the account database (`getpwuid_r`'s
/// `pw_dir`), `None` when it has no entry or the lookup fails. Its callers:
/// `composer_probe::install::spawn_start_dir` and the launch folder
/// a spawn records (`agent_pty::effective_launch_dir`, PRD #1790).
#[cfg(unix)]
pub(crate) fn passwd_home(uid: u32) -> Option<std::ffi::OsString> {
    use std::os::unix::ffi::OsStringExt;
    reentrant_lookup(|buf| {
        let mut record = std::mem::MaybeUninit::<libc::passwd>::uninit();
        let mut found: *mut libc::passwd = std::ptr::null_mut();
        // SAFETY: as in `user_record`.
        let rc = unsafe {
            libc::getpwuid_r(
                uid,
                record.as_mut_ptr(),
                buf.as_mut_ptr(),
                buf.len(),
                &mut found,
            )
        };
        if rc != 0 {
            return Err(rc);
        }
        if found.is_null() {
            return Ok(None);
        }
        // SAFETY: a non-null `found` means the call filled `record`, whose
        // `pw_dir` points into `buf`, still alive here.
        let record = unsafe { record.assume_init() };
        let dir = unsafe { std::ffi::CStr::from_ptr(record.pw_dir) };
        Ok(Some(std::ffi::OsString::from_vec(dir.to_bytes().to_vec())))
    })
}

/// `uid`'s login name and primary gid.
#[cfg(unix)]
fn user_record(uid: u32) -> Option<(Vec<u8>, u32)> {
    reentrant_lookup(|buf| {
        let mut record = std::mem::MaybeUninit::<libc::passwd>::uninit();
        let mut found: *mut libc::passwd = std::ptr::null_mut();
        // SAFETY: `record` and `buf` are writable for the sizes passed, and
        // `found` is a valid out-pointer; all three outlive the call.
        let rc = unsafe {
            libc::getpwuid_r(
                uid,
                record.as_mut_ptr(),
                buf.as_mut_ptr(),
                buf.len(),
                &mut found,
            )
        };
        if rc != 0 {
            return Err(rc);
        }
        if found.is_null() {
            return Ok(None);
        }
        // SAFETY: a non-null `found` means the call filled `record`, whose
        // `pw_name` points into `buf`, still alive here.
        let record = unsafe { record.assume_init() };
        let name = unsafe { std::ffi::CStr::from_ptr(record.pw_name) };
        Ok(Some((name.to_bytes().to_vec(), record.pw_gid)))
    })
}

/// `gid`'s name and supplementary members.
#[cfg(unix)]
fn group_record(gid: u32) -> Option<(Vec<u8>, Vec<Vec<u8>>)> {
    reentrant_lookup(|buf| {
        let mut record = std::mem::MaybeUninit::<libc::group>::uninit();
        let mut found: *mut libc::group = std::ptr::null_mut();
        // SAFETY: as in `user_record`.
        let rc = unsafe {
            libc::getgrgid_r(
                gid,
                record.as_mut_ptr(),
                buf.as_mut_ptr(),
                buf.len(),
                &mut found,
            )
        };
        if rc != 0 {
            return Err(rc);
        }
        if found.is_null() {
            return Ok(None);
        }
        // SAFETY: a non-null `found` means the call filled `record`; `gr_name`
        // and the NULL-terminated `gr_mem` array point into `buf`.
        let record = unsafe { record.assume_init() };
        let name = unsafe { std::ffi::CStr::from_ptr(record.gr_name) }
            .to_bytes()
            .to_vec();
        let mut members = Vec::new();
        let mut cursor = record.gr_mem;
        // SAFETY: `gr_mem` is a NULL-terminated array of C strings in `buf`.
        // Its entries are read unaligned: macOS was seen to place the array at
        // an address that is not a multiple of 8, and an aligned `buf` does
        // not settle where in it the array goes.
        unsafe {
            while !cursor.is_null() {
                let member = cursor.read_unaligned();
                if member.is_null() {
                    break;
                }
                members.push(std::ffi::CStr::from_ptr(member).to_bytes().to_vec());
                cursor = cursor.add(1);
            }
        }
        Ok(Some((name, members)))
    })
}

/// The gid of the group called `name`.
#[cfg(target_os = "macos")]
fn group_id_named(name: &std::ffi::CStr) -> Option<u32> {
    reentrant_lookup(|buf| {
        let mut record = std::mem::MaybeUninit::<libc::group>::uninit();
        let mut found: *mut libc::group = std::ptr::null_mut();
        // SAFETY: as in `user_record`; `name` is a valid C string.
        let rc = unsafe {
            libc::getgrnam_r(
                name.as_ptr(),
                record.as_mut_ptr(),
                buf.as_mut_ptr(),
                buf.len(),
                &mut found,
            )
        };
        if rc != 0 {
            return Err(rc);
        }
        if found.is_null() {
            return Ok(None);
        }
        // SAFETY: a non-null `found` means the call filled `record`.
        Ok(Some(unsafe { record.assume_init() }.gr_gid))
    })
}

/// Whether a deck-owned pin **already sitting in an agent's configuration** —
/// the executable path a previously written hook command names — must be
/// replaced by a freshly resolved durable path, rather than carried forward.
///
/// This is the read side of [`durable_binary_path`], and it exists because
/// issue #536 was not closed by fixing the write side alone (PRD #381 audit,
/// MEDIUM-1). Both self-heal checks used to ask nothing but
/// [`std::path::Path::try_exists`]. For a legacy pin of the BARE
/// `dot-agent-deck` — exactly what the old code wrote — `try_exists` resolves
/// **relative to the process cwd**, so launching the deck from any directory
/// that happens to contain a file of that name made the bare pin look alive,
/// and it was preserved. At hook-fire time `/bin/sh` and Node's `execFileSync`
/// resolve that same persisted bare name through the **agent's** `$PATH`, not
/// against the cwd-relative file that suppressed the repair — which is #536's
/// arbitrary-execution vector, surviving the change that claims to close it.
/// A relative path, a directory, a non-executable file and a live
/// `target/{debug,release}` path all slipped through the same gate, for the
/// same reason: it only ever asked "is this not `Ok(false)`".
///
/// So a pin is preserved only when it satisfies the invariant a freshly
/// resolved path satisfies: absolute, present, a regular file, executable by
/// this user, and not a build artifact.
///
/// **The one benefit of the doubt is kept, and narrowed.** A stat that returns
/// `Err` — permission denied, an unmounted or stale mount — on an otherwise
/// **well-formed absolute** pin still means "leave alone", because deleting a
/// working user's hook is worse than leaving a stale one, and that is the
/// fail-safe direction PRD #381 Open Question 3 settles on. What changed is
/// that a MALFORMED pin — bare, or relative — is no longer eligible for it at
/// all: there is no reading under which such a value is a path the deck should
/// keep.
///
/// Note this is deliberately NOT [`untrusted_writer`]'s question (issue #732).
/// That check picks between candidates the resolver is free to reject; this
/// one decides whether to overwrite a value the user may have put there on
/// purpose, so it stays at "is this a usable absolute executable". The trust
/// policy governs what the deck writes; it does not re-judge a pin already in
/// an agent's config.
pub(crate) fn pin_is_repairable(pin: &str) -> bool {
    let path = Path::new(pin);
    // Bare or relative: #536's own shape, and cwd-dependent by construction.
    if !path.is_absolute() {
        return true;
    }
    match path.try_exists() {
        // Positively reported missing by the OS.
        Ok(false) => true,
        // Could not determine. Well-formed, so leave it alone.
        Err(_) => false,
        Ok(true) => !is_executable_file(path) || is_build_artifact_path(path),
    }
}

/// Whether `path` is positively a live, durable deck install: absolute, reported
/// to exist, an executable file, and not cargo build output — neither as
/// spelled nor once its symlinks are resolved. Every term must be established —
/// a path whose existence cannot be read is not one, and nor is one whose
/// target cannot be resolved. The automatic hook install keeps another
/// install's entry only on this (`agent_hook_config::auto_install_keeps`).
///
/// The resolved check is what stops a symlink outside any build tree that
/// points into one (`/usr/local/bin/dot-agent-deck -> …/target/debug/…`, or into
/// a custom cargo target dir) from being kept: the binary behind it is rebuilt
/// or deleted by `cargo`, whatever the link is called. This is deliberately the
/// opposite of [`durable_binary_path`]'s step 2a, which writes such a
/// `~/.local/bin` link without canonicalizing: that is the installing binary
/// naming itself, while this decides whether to defer to ANOTHER install, and
/// there the fail-safe direction is to replace.
pub(crate) fn is_live_durable_install(path: &Path) -> bool {
    path.is_absolute()
        && matches!(path.try_exists(), Ok(true))
        && is_executable_file(path)
        && !is_build_artifact_path(path)
        && resolved_install_is_not_build_output(std::fs::canonicalize(path))
}

/// The resolved half of [`is_live_durable_install`]: `canonical` is the pin's
/// canonicalized target, and a target that could not be resolved is not kept.
fn resolved_install_is_not_build_output(canonical: std::io::Result<PathBuf>) -> bool {
    canonical.is_ok_and(|target| !is_build_artifact_path(&target))
}

/// Single-quote `path` for a POSIX shell only when it contains a character
/// outside a conservative safe set; otherwise return it unchanged. Canonical
/// copy of the helper once duplicated in the hook adapters, which reach it
/// through
/// [`native_shell_command_word`] rather than defining their own (issue
/// prageethw/dot-agent-deck#253: [`binary_name`]'s absolute-path fallback needed the
/// same quoting, so the third call site is what pushed the helper here rather
/// than re-duplicating it a third time).
///
/// This is the POSIX arm only. It is NOT the right quoter for a command line
/// `cmd.exe` will run — see [`cmd_quote_if_needed`] and the selector above it
/// (issue #734) — and it stays the unconditional one for
/// [`posix_command_word`], whose consumer is a bash-fenced example on every
/// platform.
pub(crate) fn shell_quote_if_needed(path: &str) -> String {
    fn is_safe(b: u8) -> bool {
        b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'/' | b'.' | b'_' | b'-' | b'+' | b'=' | b':' | b'@' | b'%' | b','
            )
    }
    if !path.is_empty() && path.bytes().all(is_safe) {
        path.to_string()
    } else {
        format!("'{}'", path.replace('\'', r"'\''"))
    }
}

/// Double-quote `path` for `cmd.exe` only when it contains a character outside
/// a conservative safe set; otherwise return it unchanged. The Windows-dialect
/// sibling of [`shell_quote_if_needed`], selected by
/// [`native_shell_command_word`] (issue #734).
///
/// The safe set and the quoting are deliberately a copy of `hooks_manage`'s own
/// `#[cfg(windows)]` arm rather than a second scheme: the deck has three hook
/// writers landing command strings in three third-party config files, and both
/// read-back paths that exist — `hooks_manage::unquote_if_needed` and
/// `tests/durable_hook_binary_path.rs`'s `unquoted_command` — try BOTH quoting
/// forms on every platform, so a config written by one writer must be readable
/// as the other's. A third dialect would be a third thing to unquote.
///
/// `\` **is** in the safe set, which is the substance of the fix: a Windows
/// path is `\`-separated, [`shell_quote_if_needed`] excludes `\`, and the
/// result was that every Codex hook command written on Windows came out
/// single-quoted — a form `cmd.exe` does not implement at all, since it treats
/// `'` as an ordinary character and would look for a file literally named
/// `'C:\…\dot-agent-deck.exe'`.
///
/// `~` is likewise safe here and is not in the POSIX set, where it triggers
/// home-directory expansion: a real Windows path such as
/// `C:\Users\RUNNER~1\AppData\…\dot-agent-deck.exe` (an 8.3 short name, which
/// is what CI runners hand out) needs no quoting at all.
///
/// `%` and `!` are excluded from the safe set, but excluding them does NOT
/// resolve them — the same over-claim `hooks_manage`'s copy warns about.
/// `cmd.exe` expands `%VAR%` even *inside* double quotes, and `!VAR!` under
/// delayed expansion; wrapping the path here changes neither. What the quoting
/// buys is limited to spaces and the other characters outside the safe set.
///
/// The `"` escape is carried over from that copy for the same
/// both-forms-readable reason, and is unreachable in practice: `"` is not a
/// legal character in a Win32 file name, so no real `path` contains one.
fn cmd_quote_if_needed(path: &str) -> String {
    fn is_safe(b: u8) -> bool {
        b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'\\' | b'/' | b'.' | b'_' | b'-' | b'+' | b'=' | b':' | b'@' | b',' | b'~'
            )
    }
    if !path.is_empty() && path.bytes().all(is_safe) {
        path.to_string()
    } else {
        format!("\"{}\"", path.replace('"', "\\\""))
    }
}

/// Spell `path` as the leading command word of a hook command line, quoted for
/// the shell that will actually EXECUTE it: `cmd.exe` on a Windows host, a
/// POSIX shell everywhere else. Issue #734.
///
/// **The question this answers is which interpreter runs the string, not which
/// OS compiled the deck** — the two only coincide because the hook command is
/// written into config the agent reads on this same machine, from
/// [`durable_binary_path`], which is this process's own executable and so is in
/// the host's own dialect.
///
/// The interpreter is a *measured* fact about each consuming agent, not an
/// assumption:
///
/// - **Antigravity** runs the string through `cmd.exe /c "<string>"` on Windows
///   and through `sh` elsewhere
///   (<https://www.antigravity.google/docs/ide/hooks>). The extra pair of
///   quotes composes with the quoting here: with four quote characters on the
///   line `cmd.exe`'s preserve-quotes rule cannot apply, so it strips the
///   leading quote and the final quote (`cmd /?`, "old behavior"), handing the
///   parser back exactly the line written here.
/// - **Codex** does not use this selector on Windows: it runs its hooks in
///   PowerShell there, and only without one in `cmd.exe`. See
///   [`powershell_or_cmd_command_word`].
/// - **Claude Code** does not use this selector, and on Windows needs no
///   quoting: the deck's entries there name the program and its `args` apart
///   ([`crate::hooks_manage::EXEC_FORM_MIN_CLAUDE_VERSION`]). A release older
///   than that gets `hooks_manage`'s own `#[cfg(windows)]` spelling.
///
/// `windows_host` is a parameter rather than a `#[cfg]` for the reason
/// [`posix_command_word`] gives, and this defect is the evidence for it: the
/// broken spelling existed only on a platform no test could observe from the
/// box this project is developed on, was type-checked by `build-windows`, and
/// so shipped.
///
/// This is deliberately NOT [`posix_command_word`], whose always-POSIX
/// behaviour is correct for its own consumer and stays untouched: the word it
/// builds is interpolated into text fenced as ```` ```bash ```` and handed to
/// an agent to run "via Bash", so the shell that executes *that* string is a
/// POSIX one whatever the host is.
pub(crate) fn native_shell_command_word(path: &str, windows_host: bool) -> String {
    if windows_host {
        cmd_quote_if_needed(path)
    } else {
        shell_quote_if_needed(path)
    }
}

/// Spell `path`, on Windows, as the leading command word of a hook command line
/// that PowerShell or `cmd.exe` may run (PRD #2829).
///
/// **Codex** needs it (`codex-rs/core/src/session/mod.rs`, `build_hooks_config`,
/// and `codex-rs/hooks/src/engine/command_runner.rs`, `build_command`, read at
/// 0.149.0, 0.179.0 and 0.180.0). It runs a hook in the session's own shell,
/// which on Windows is `pwsh` or `powershell` with `-NoProfile -Command <line>`,
/// and only when it finds neither, `cmd.exe` with `/C ""<line>""`. PowerShell
/// reads a line that starts with a quoted path as a string followed by
/// something unexpected, and runs nothing: every deck hook ended with exit code
/// 1 when the deck's folder had a space, as the installer's default folder has.
///
/// So the drive stays outside the quotes ([`pasted_windows_program`]), which
/// both run. A path without such a form is quoted for `cmd.exe`: an installer
/// refuses one that PowerShell would expand
/// ([`crate::agent_hook_config::ensure_hook_path_is_safe_for`]).
pub(crate) fn powershell_or_cmd_command_word(path: &str) -> String {
    pasted_windows_program(path).unwrap_or_else(|| cmd_quote_if_needed(path))
}

/// `word` as one argument of a command the deck prints for a person to paste
/// into a terminal on this machine (PRD #2828). Elsewhere than on Windows,
/// [`shell_quote_if_needed`]. On Windows the terminal is `cmd.exe` or
/// PowerShell and the deck cannot tell which, so the word is one both read
/// the same: bare, or in double quotes, as [`cmd_quote_if_needed`] writes it.
///
/// Two kinds of word have no such form:
///
/// - one with a `%`: `cmd.exe` replaces `%NAME%` inside double quotes too. It
///   is quoted all the same, as [`cmd_quote_if_needed`] does.
/// - one PowerShell would expand inside double quotes ([`powershell_expands`]).
///   It is written for PowerShell alone, in single quotes, which `cmd.exe` does
///   not understand.
///
/// So it is for the user's own text, such as a key's path. Text a project
/// brings goes through [`pasted_untrusted_word`].
///
/// Not for a command an agent runs in Bash, nor for one another machine's
/// shell reads.
pub(crate) fn pasted_command_word(word: &str, windows_host: bool) -> String {
    if !windows_host {
        return shell_quote_if_needed(word);
    }
    if powershell_expands(word) {
        return powershell_literal(word);
    }
    // Bare for `cmd.exe`, and not something PowerShell reads as more than a
    // word: a list, a splat, a home folder, a parameter.
    if cmd_quote_if_needed(word) == word
        && !word.contains(',')
        && !word.starts_with(['-', '@', '~', '=', '+'])
    {
        return word.to_string();
    }
    // A `\` before the closing quote would escape it for the program.
    let trailing = word.len() - word.trim_end_matches('\\').len();
    format!("\"{word}{}\"", "\\".repeat(trailing))
}

/// [`pasted_command_word`] for text the user did not write, such as a name from
/// a project's config: `None` on Windows when `cmd.exe` or PowerShell could
/// take part of it for something else, so that no command holding it is shown.
///
/// Inside double quotes that is `%` (`%CMDCMDLINE:~0,1%` can be a `"`), and `!`
/// where delayed expansion is on, for `cmd.exe`; `$`, the backtick and the
/// typographic double quotes for PowerShell; and `"` for both, since Windows
/// PowerShell 5.1 hands it to a program unescaped. A line break ends the line,
/// and another control or invisible direction character is shown escaped, which
/// names something else. A single quote, a typographic one included, is only
/// itself there.
///
/// Public for the desktop app, which quotes for a deck on Windows whatever
/// system it runs on itself.
pub fn pasted_untrusted_word(word: &str, windows_host: bool) -> Option<String> {
    if windows_host && word.contains(misread_in_windows_terminal) {
        return None;
    }
    Some(pasted_command_word(word, windows_host))
}

/// Whether a Windows terminal could take `c` for something else inside double
/// quotes ([`pasted_untrusted_word`]).
fn misread_in_windows_terminal(c: char) -> bool {
    matches!(c, '%' | '!' | '\u{2028}' | '\u{2029}')
        || POWERSHELL_EXPANDS.contains(&c)
        || c.is_control()
        || crate::untrusted_text::is_bidi_format_char(c)
}

/// [`pasted_untrusted_word`] for a project's folder, in the spelling the user
/// knows ([`without_verbatim_prefix`]). For a folder no command can hold, the
/// error is what the person does instead, as an instruction to continue a
/// sentence with.
pub fn pasted_untrusted_folder(path: &str, windows_host: bool) -> Result<String, String> {
    let path = without_verbatim_prefix(path);
    pasted_untrusted_word(&path, windows_host).ok_or_else(|| fix_folder_name(&path))
}

/// What a person does about the folders in `path` whose names a Windows terminal
/// could misread, saying which characters of them are the cause. All of them are
/// named, the deepest first, so that nobody renames one only to be told of the
/// next, and each path still holds when it is that folder's turn.
fn fix_folder_name(path: &str) -> String {
    let separator = ['\\', '/'];
    let mut folders: Vec<&str> = Vec::new();
    // A server or a share, such as `\\wsl$`, is not the user's to rename.
    let mut share = None;
    let mut found: Vec<String> = Vec::new();
    let mut start = 0;
    for name in path.split(separator) {
        let folder = &path[..start + name.len()];
        start = folder.len() + 1;
        if !name.contains(misread_in_windows_terminal) {
            continue;
        }
        if folder
            .strip_prefix(r"\\")
            .is_some_and(|rest| rest.matches(separator).count() < 2)
        {
            share = Some(folder);
        } else {
            folders.insert(0, folder);
        }
        for c in name.chars().filter(|c| misread_in_windows_terminal(*c)) {
            let shown = if matches!(c, '\u{2028}' | '\u{2029}')
                || c.is_control()
                || crate::untrusted_text::is_bidi_format_char(c)
            {
                format!("the invisible {}", c.escape_unicode())
            } else {
                c.to_string()
            };
            if !found.contains(&shown) {
                found.push(shown);
            }
        }
    }
    let listed = |all: &[String]| match all {
        [init @ .., last] if !init.is_empty() => format!("{} and {last}", init.join(", ")),
        _ => all.concat(),
    };
    let names = if folders.len() + usize::from(share.is_some()) > 1 {
        "whose names have"
    } else {
        "whose name has"
    };
    let characters = if found.len() > 1 {
        "characters"
    } else {
        "a character"
    };
    let mut act: Vec<String> = Vec::new();
    // The deck looks at a folder now and then, and Windows renames none that is
    // in use.
    let mut retry = "";
    if !folders.is_empty() {
        let word = if folders.len() > 1 {
            "folders"
        } else {
            "folder"
        };
        let folders: Vec<String> = folders.iter().map(|f| f.to_string()).collect();
        act.push(format!("rename the {word} {}", listed(&folders)));
        retry = ", trying again if Windows says a folder is in use";
    }
    if let Some(share) = share {
        act.push(format!("open the project by another path than {share}"));
    }
    format!(
        "{}, {names} {characters} a Windows terminal could misread ({}){retry}",
        act.join(" and "),
        listed(&found)
    )
}

/// `path` as the program of a command a person pastes into `cmd.exe` or
/// PowerShell, in the form both run, or `None` when there is none (PRD #2828).
/// PowerShell runs a program named by a quoted string only through its `&`,
/// which `cmd.exe` refuses; it does run a word that only *continues* in quotes,
/// so the drive stays outside them: `C:\"Program Files\deck.exe"`.
pub(crate) fn pasted_windows_program(path: &str) -> Option<String> {
    if powershell_expands(path) {
        return None;
    }
    let start = match path.as_bytes() {
        [drive, b':', b'\\', ..] if drive.is_ascii_alphabetic() => 3,
        [b'\\', b'\\', ..] => 2,
        _ => return None,
    };
    if pasted_command_word(path, true) == path {
        return Some(path.to_string());
    }
    let (root, rest) = path.split_at(start);
    Some(format!("{root}\"{rest}\""))
}

/// Whether PowerShell reads something in `word` inside double quotes as more
/// than itself: a variable or `$(…)`, its escape character, or a character it
/// takes for the closing quote, the typographic ones included.
pub(crate) fn powershell_expands(word: &str) -> bool {
    word.contains(POWERSHELL_EXPANDS)
}

/// The characters of [`powershell_expands`].
const POWERSHELL_EXPANDS: [char; 6] = ['$', '`', '"', '\u{201C}', '\u{201D}', '\u{201E}'];

/// `word` as a PowerShell string in which nothing is expanded: in single
/// quotes, each one inside doubled. PowerShell reads the typographic single quotes as `'`.
pub(crate) fn powershell_literal(word: &str) -> String {
    let mut quoted = String::from("'");
    for c in word.chars() {
        quoted.push(c);
        if matches!(c, '\'' | '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}') {
            quoted.push(c);
        }
    }
    quoted.push('\'');
    quoted
}

/// How [`resolve_socket_path`] and [`resolve_attach_socket_path`] arrived at
/// an address, carried alongside it by [`ResolvedEndpoint`].
///
/// **Provenance, deliberately not re-derived from the path** (issue #1121
/// round two). The first cut of that issue decided "is this the fallback
/// endpoint?" by comparing the resolved path against [`fallback_socket_path`],
/// and path equality is not provenance: an explicit `DOT_AGENT_DECK_SOCKET` —
/// or an `$XDG_RUNTIME_DIR` — that happens to spell the same address as the
/// computed fallback satisfies that comparison while being neither. The
/// consequence was that an explicit override could send the connect side off
/// to consult the pre-#1121 spelling and hand back a *different* daemon than
/// the one the operator named. Every decision that used to read an equality
/// reads this instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EndpointSource {
    /// An explicit `DOT_AGENT_DECK_SOCKET` / `DOT_AGENT_DECK_ATTACH_SOCKET`,
    /// or an address a caller chose outright ([`crate::daemon_client::LocalEndpoint::at`]).
    Override,
    /// The platform default that is not the temp-dir fallback: an
    /// `$XDG_RUNTIME_DIR` endpoint on Unix, a named pipe on Windows.
    PlatformDefault,
    /// The per-uid temp-dir fallback ([`fallback_endpoint_dir`]) — Unix, with
    /// `XDG_RUNTIME_DIR` unset and no override. The one arm with a directory
    /// to create and a pre-#1121 spelling to consult.
    Fallback,
    /// The pre-#1121 flat temp-dir spelling, selected by
    /// [`crate::endpoint_resolve`]'s connect-side compatibility read. **Not a
    /// primary endpoint** — see [`ResolvedEndpoint::is_primary`].
    LegacyCompat,
    /// A daemon found answering inside a **relocated** endpoint directory —
    /// the unguessable owner-only sibling of [`fallback_endpoint_dir`] that
    /// `daemon serve` binds into when another uid already holds the
    /// predictable name (issue #1173; see [`crate::endpoint_resolve`]'s
    /// "When the per-uid directory is taken"). Selected by the connect side's
    /// discovery, so, like [`Self::LegacyCompat`], **not a primary endpoint**:
    /// a client talks to the daemon there but never unlinks, lazy-spawns at or
    /// polls that address, because a daemon started later chooses its own
    /// directory afresh ([`crate::endpoint_resolve::prepare_bind_endpoint`]).
    Relocated,
}

impl EndpointSource {
    /// See [`ResolvedEndpoint::is_primary`]: false for the two arms a client
    /// reaches only by **discovering** a daemon that is already answering —
    /// [`Self::LegacyCompat`] and [`Self::Relocated`] — and true for every arm
    /// a daemon started now would bind.
    pub fn is_primary(self) -> bool {
        !matches!(self, Self::LegacyCompat | Self::Relocated)
    }
}

/// An endpoint address together with [`EndpointSource`], the arm that produced
/// it.
///
/// Pure: constructing one reads the environment but touches no filesystem, so
/// it is as safe to call from a hook client in a scrubbed environment as the
/// bare resolvers it wraps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedEndpoint {
    path: PathBuf,
    source: EndpointSource,
}

impl ResolvedEndpoint {
    /// Pair an address with the arm that produced it.
    pub fn new(path: PathBuf, source: EndpointSource) -> Self {
        Self { path, source }
    }

    /// The address itself.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The address, consuming the provenance — for the many callers that only
    /// ever wanted a path.
    pub fn into_path(self) -> PathBuf {
        self.path
    }

    /// Which arm produced [`Self::path`].
    pub fn source(&self) -> EndpointSource {
        self.source
    }

    /// Is this an address a client of this build may treat as the deck's own
    /// — **create, unlink, lazy-spawn at, or wait for a daemon to bind**?
    ///
    /// True for every arm but [`EndpointSource::LegacyCompat`] and
    /// [`EndpointSource::Relocated`]. A relocated address is excluded for the
    /// same reason in a different place: the daemon that bound it chose its
    /// directory by what the filesystem looked like when *it* started, and a
    /// replacement started now may choose another — so an address found by
    /// discovery is one to talk to, not one to spawn at or poll.
    ///
    /// A client does none of those at the pre-#1121 spelling, and the reason is sharper than
    /// tidiness: [`crate::daemon_attach::ensure_daemon_running`]'s stale-inode
    /// recovery `remove_file`s the address it is given, and its poll loop then
    /// waits for a freshly-spawned daemon to appear *there* — but a fresh
    /// daemon binds [`socket_path`] and not the legacy spelling. Handed a
    /// legacy address whose daemon had died, it would unlink our own old socket
    /// and then poll an address no daemon of this build binds, for the whole
    /// [`crate::daemon_attach::DAEMON_START_POLL_TIMEOUT`].
    pub fn is_primary(&self) -> bool {
        self.source.is_primary()
    }
}

/// The temp directory the Unix endpoint fallback is rooted at:
/// [`std::env::temp_dir`], except that an **empty** `TMPDIR` resolves to
/// `/tmp` (issue #1121 round two).
///
/// `std::env::temp_dir()` honours an empty `TMPDIR` literally and yields
/// `PathBuf::from("")`, which makes the fallback endpoint the *relative* path
/// `dot-agent-deck-{uid}/hook.sock`. That is not merely odd, it is
/// unresolvable across processes: `bind(2)` accepts a relative pathname
/// perfectly well, so the daemon would bind one address relative to its own
/// cwd while a hook client in an agent's cwd computed another — and
/// [`crate::remote_tunnel::REMOTE_SOCKET_PROBE`], which spells the same rung
/// `${TMPDIR:-/tmp}`, would answer `/tmp/...` and match neither. Normalising
/// here is what keeps the two ends in step; the shell keeps its `:-`.
///
/// Only the *empty* case is normalised. A non-empty relative `TMPDIR` is left
/// alone because `${TMPDIR:-/tmp}` leaves it alone too — `:-` substitutes on
/// unset or null, and on nothing else.
#[cfg(unix)]
fn endpoint_temp_dir() -> PathBuf {
    normalise_temp_dir(std::env::temp_dir())
}

/// [`endpoint_temp_dir`]'s rule, over an explicit value.
///
/// Pure, so the rule is testable without setting `TMPDIR` — which is
/// process-global and read by several resolvers, the same reason
/// [`fallback_endpoint_dir_in`] takes its directory as an argument.
#[cfg(unix)]
fn normalise_temp_dir(temp_dir: PathBuf) -> PathBuf {
    if temp_dir.as_os_str().is_empty() {
        return PathBuf::from(EMPTY_TMPDIR_FALLBACK_ROOT);
    }
    temp_dir
}

/// What [`endpoint_temp_dir`] substitutes for an empty `TMPDIR`, matching the
/// `${TMPDIR:-/tmp}` in [`crate::remote_tunnel::REMOTE_SOCKET_PROBE`].
#[cfg(unix)]
const EMPTY_TMPDIR_FALLBACK_ROOT: &str = "/tmp";

/// The directory pre-#1121 builds hardcoded their endpoints into.
#[cfg(unix)]
const LEGACY_ENDPOINT_ROOT: &str = "/tmp";

/// Test-only: the environment variable that relocates
/// [`legacy_socket_path`] / [`legacy_attach_socket_path`], **only** in a build
/// carrying the `e2e` Cargo feature.
///
/// The three `error/socket/009-011` scenarios drive the real binary through
/// the compatibility read, and without this they can only do it against the
/// literal `/tmp/dot-agent-deck[-attach]-{uid}.sock` of the uid running the
/// suite — the same two addresses a live deck on that host uses. That is the
/// issue #428 incident class: a test planting, binding and cleaning production
/// endpoints.
///
/// **Gated on the feature, exactly like [`effective_current_exe`]'s seam, and
/// for the reason recorded there** — an ungated env seam stays
/// "production-active": present, and consultable, in every build. Under
/// `cargo build --release` or a plain `cargo test-fast` the read below does
/// not exist in the artifact at all, so there is no code path for production
/// to take.
///
/// It is an **environment variable** rather than that seam's `OnceLock`
/// because the thing to redirect lives in another process: these scenarios
/// launch the deck binary and its detached daemon, and a value set in the test
/// process cannot reach either. The feature gate is what carries the property;
/// the mechanism is chosen by where the override has to arrive.
#[cfg(all(unix, feature = "e2e"))]
pub const TEST_LEGACY_ENDPOINT_ROOT_ENV: &str = "DOT_AGENT_DECK_TEST_LEGACY_ENDPOINT_ROOT";

/// The directory the legacy resolvers spell their addresses under — a literal
/// `/tmp`, or the [`TEST_LEGACY_ENDPOINT_ROOT_ENV`] override when one is set.
#[cfg(all(unix, feature = "e2e"))]
fn legacy_endpoint_root() -> PathBuf {
    legacy_endpoint_root_from(std::env::var_os(TEST_LEGACY_ENDPOINT_ROOT_ENV))
}

/// [`legacy_endpoint_root`]'s rule, over an explicit override value — pure, so
/// it is testable without setting a process-global variable. An unset **or
/// empty** override falls through to the literal, matching how every other
/// override in this module treats an empty value (issue #898).
#[cfg(all(unix, feature = "e2e"))]
fn legacy_endpoint_root_from(override_value: Option<std::ffi::OsString>) -> PathBuf {
    match override_value {
        Some(root) if !root.is_empty() => PathBuf::from(root),
        _ => PathBuf::from(LEGACY_ENDPOINT_ROOT),
    }
}

/// The directory the legacy resolvers spell their addresses under. A literal
/// `/tmp`, with no override of any kind in a build without the `e2e` feature.
#[cfg(all(unix, not(feature = "e2e")))]
fn legacy_endpoint_root() -> PathBuf {
    PathBuf::from(LEGACY_ENDPOINT_ROOT)
}

/// File name of the hook-ingestion endpoint inside [`fallback_endpoint_dir`].
#[cfg(unix)]
const FALLBACK_HOOK_ENDPOINT_FILE: &str = "hook.sock";

/// File name of the streaming-attach endpoint inside [`fallback_endpoint_dir`].
#[cfg(unix)]
pub(crate) const FALLBACK_ATTACH_ENDPOINT_FILE: &str = "attach.sock";

/// The private directory the Unix endpoints fall back into when
/// `XDG_RUNTIME_DIR` is unset — an ordinary ssh session or a container
/// (issue #1121).
///
/// `<temp dir>/dot-agent-deck-{uid}`, created through
/// [`crate::platform::fsperm::ensure_owner_only_dir`] by
/// [`crate::endpoint_resolve::ensure_endpoint_dir`] on the side that is about
/// to **bind**. This function itself is pure: it computes a path and touches
/// no filesystem.
///
/// The endpoints used to sit directly in the temp dir as
/// `dot-agent-deck-{uid}.sock` / `dot-agent-deck-attach-{uid}.sock`. That is
/// world-writable and sticky, so a **different uid** could create an entry at
/// either path, after which the daemon's `bind(2)` sees `EADDRINUSE` and our
/// own `remove_file` fails `EPERM` — the deck could not use its default
/// endpoint again until the squatter or root cleared it. Inside a directory we
/// own at `0o700` there is no entry an unprivileged foreign uid can create.
/// **Under `XDG_RUNTIME_DIR` (mode `0o700`, ours) no unprivileged foreign uid
/// can create the entry, so that path was never reachable this way** and it
/// does not move; the exposure was bounded by the directory rather than by the
/// fallback existing. (Root is outside all of this, as it is outside every
/// filesystem permission — it is not the actor this is written against.)
///
/// `std::env::temp_dir()`, not a hardcoded `/tmp`, matching
/// [`crate::remote_tunnel::tunnel_socket_dir_in`], which already solves this
/// for ssh-forwarded sockets. The name does not collide with that module's own
/// `dot-agent-deck-tunnels-{uid}`.
///
/// **This directory's own name is predictable**, so another uid can create it
/// first. When one has, `daemon serve` binds in a relocated sibling
/// (`dot-agent-deck-{uid}.<16 hex>`) instead of refusing to start, and the
/// connect side finds it by listing (issue #1173) — see
/// [`crate::endpoint_resolve::prepare_bind_endpoint`]. This function does not
/// know about that and must not learn: it stays the pure, infallible answer
/// for a host where the name is free, which is every host where nobody took
/// it.
#[cfg(unix)]
pub fn fallback_endpoint_dir() -> PathBuf {
    fallback_endpoint_dir_in(&endpoint_temp_dir())
}

/// [`fallback_endpoint_dir`] against an explicit temp dir.
///
/// Split out so a test can choose the directory **without setting a
/// process-global environment variable** — the same reason
/// [`crate::remote_tunnel::tunnel_socket_dir_in`] takes one. `TMPDIR` and
/// `XDG_RUNTIME_DIR` are read by several resolvers and `cargo test` runs unit
/// tests as threads in one process, so a test that mutated either would race
/// every other test in the binary rather than only its own.
#[cfg(unix)]
fn fallback_endpoint_dir_in(temp_dir: &Path) -> PathBuf {
    temp_dir.join(format!("dot-agent-deck-{}", current_uid()))
}

/// The fallback hook endpoint, whatever the environment currently says.
///
/// [`socket_path`] returns this only when nothing overrides it; this returns it
/// unconditionally, which is how [`crate::endpoint_resolve`] tests "is the path
/// we resolved the fallback one?" with a single comparison instead of a second
/// copy of the environment rules that could drift out of step.
#[cfg(unix)]
pub fn fallback_socket_path() -> PathBuf {
    fallback_endpoint_dir().join(FALLBACK_HOOK_ENDPOINT_FILE)
}

/// The fallback attach endpoint, whatever the environment currently says. See
/// [`fallback_socket_path`].
#[cfg(unix)]
pub fn fallback_attach_socket_path() -> PathBuf {
    fallback_endpoint_dir().join(FALLBACK_ATTACH_ENDPOINT_FILE)
}

/// The hook endpoint spelling builds before issue #1121 hardcoded:
/// `/tmp/dot-agent-deck-{uid}.sock`.
///
/// **The `/tmp` here is a literal on purpose and must stay one.** It is not a
/// stale copy of [`fallback_endpoint_dir`]'s `std::env::temp_dir()` — it is
/// what older builds actually wrote, and they wrote `/tmp` with no `$TMPDIR`
/// consultation at all. On macOS `temp_dir()` is `$TMPDIR` under
/// `/var/folders/…`, so "fixing" this to use it would look for an old daemon
/// somewhere it has never bound.
///
/// **Discovery only reads it, so nothing that sits here can wedge the deck.**
/// [`crate::endpoint_resolve`]'s connect-side discovery reads it, to find a
/// daemon from an older build still listening there, and never binds or
/// creates it. That is what keeps the squatting problem this issue fixes from
/// simply moving here: an entry another uid planted at this path can at worst
/// fail the probe — [`crate::platform::fsperm::verify_endpoint_trusted`]'s
/// `lstat` refuses it (issue #1020) — and we fall through to the new path.
///
/// From issue #1211 until issue #1213, `daemon serve` also bound this path as
/// a best-effort alias beside its primary endpoint, so a client from before
/// #1121 found a newer daemon; #1213 removed the alias. An earlier version of
/// the bolded sentence also said "never unlinked", which was one quantifier
/// too wide. A legacy address chosen by the compatibility read
/// used to be wrapped in the same [`crate::daemon_client::LocalEndpoint`] that
/// [`crate::daemon_attach::ensure_daemon_running`]'s stale-inode recovery
/// takes, so an older daemon dying in the window between the probe and that
/// function's own re-probe got **our own** dead legacy socket unlinked.
/// [`ResolvedEndpoint::is_primary`] is what now keeps a legacy address out of
/// that function; a **foreign** entry was never at risk either way, because
/// the unlink sits behind the same `lstat` the probe uses.
#[cfg(unix)]
pub fn legacy_socket_path() -> PathBuf {
    legacy_endpoint_root().join(format!("dot-agent-deck-{}.sock", current_uid()))
}

/// The attach endpoint spelling builds before issue #1121 hardcoded:
/// `/tmp/dot-agent-deck-attach-{uid}.sock`. Literal `/tmp`, and read only by
/// the connect side, for the same reasons — see [`legacy_socket_path`].
#[cfg(unix)]
pub fn legacy_attach_socket_path() -> PathBuf {
    legacy_endpoint_root().join(format!("dot-agent-deck-attach-{}.sock", current_uid()))
}

/// [`socket_path`]'s Unix platform default against an explicit
/// `$XDG_RUNTIME_DIR` and temp dir — the testable seam, see
/// [`fallback_endpoint_dir_in`].
#[cfg(unix)]
fn unix_socket_path_in(runtime_dir: Option<&Path>, temp_dir: &Path) -> PathBuf {
    match runtime_dir {
        Some(runtime_dir) => runtime_dir.join("dot-agent-deck.sock"),
        None => fallback_endpoint_dir_in(temp_dir).join(FALLBACK_HOOK_ENDPOINT_FILE),
    }
}

/// [`attach_socket_path`]'s Unix platform default against an explicit
/// `$XDG_RUNTIME_DIR` and temp dir — the testable seam, see
/// [`fallback_endpoint_dir_in`].
#[cfg(unix)]
fn unix_attach_socket_path_in(runtime_dir: Option<&Path>, temp_dir: &Path) -> PathBuf {
    match runtime_dir {
        Some(runtime_dir) => runtime_dir.join("dot-agent-deck-attach.sock"),
        None => fallback_endpoint_dir_in(temp_dir).join(FALLBACK_ATTACH_ENDPOINT_FILE),
    }
}

/// Hook-ingestion endpoint. Unix: a Unix-domain-socket path
/// (`$XDG_RUNTIME_DIR/dot-agent-deck.sock` else
/// `<temp dir>/dot-agent-deck-{uid}/hook.sock` — see
/// [`fallback_endpoint_dir`]). Windows: the named-pipe
/// `\\.\pipe\dot-agent-deck-{user}-hook`, where `{user}` is the non-colliding
/// per-user token from [`endpoint_user_suffix`].
///
/// `DOT_AGENT_DECK_SOCKET` overrides on both platforms.
///
/// **Pure and infallible, and that is load-bearing.** Hook clients call this
/// from inside an agent's deliberately scrubbed environment, and so do
/// `daemon status`, the desktop bridge and read-only diagnostics. It computes
/// a path and does no filesystem I/O — creating the fallback directory belongs
/// to [`crate::endpoint_resolve::ensure_endpoint_dir`], which the side about to
/// **bind** calls.
pub fn socket_path() -> PathBuf {
    resolve_socket_path().into_path()
}

/// [`socket_path`] with the arm that produced it — see [`EndpointSource`] for
/// why provenance is carried rather than inferred from the address.
pub fn resolve_socket_path() -> ResolvedEndpoint {
    if let Ok(path) = std::env::var("DOT_AGENT_DECK_SOCKET") {
        return ResolvedEndpoint::new(PathBuf::from(path), EndpointSource::Override);
    }

    #[cfg(unix)]
    {
        // Byte-identical to the pre-#1121 `XDG_RUNTIME_DIR` branch, emptiness
        // guard included (there is none: an empty value yields the same
        // relative `dot-agent-deck.sock` it always did).
        let runtime_dir = std::env::var("XDG_RUNTIME_DIR").ok();
        let runtime_dir = runtime_dir.as_deref().map(Path::new);
        ResolvedEndpoint::new(
            unix_socket_path_in(runtime_dir, &endpoint_temp_dir()),
            unix_endpoint_source(runtime_dir),
        )
    }
    #[cfg(windows)]
    {
        ResolvedEndpoint::new(default_pipe_name("hook"), EndpointSource::PlatformDefault)
    }
}

/// Which arm a Unix platform default came from: `$XDG_RUNTIME_DIR` when one is
/// set, otherwise the per-uid temp-dir fallback.
#[cfg(unix)]
fn unix_endpoint_source(runtime_dir: Option<&Path>) -> EndpointSource {
    match runtime_dir {
        Some(_) => EndpointSource::PlatformDefault,
        None => EndpointSource::Fallback,
    }
}

/// Streaming-attach endpoint (separate from the hook endpoint so the two
/// protocols have disjoint wire formats — hook is line-delimited JSON, attach
/// is a binary frame protocol). Unix: `$XDG_RUNTIME_DIR/dot-agent-deck-attach.sock`
/// else `<temp dir>/dot-agent-deck-{uid}/attach.sock` (see
/// [`fallback_endpoint_dir`]). Windows: the named pipe
/// `\\.\pipe\dot-agent-deck-{user}-attach` (`{user}` per
/// [`endpoint_user_suffix`]).
///
/// `DOT_AGENT_DECK_ATTACH_SOCKET` overrides on both platforms.
///
/// Pure and infallible for the reason [`socket_path`] gives.
pub fn attach_socket_path() -> PathBuf {
    resolve_attach_socket_path().into_path()
}

/// [`attach_socket_path`] with the arm that produced it. [`resolve_socket_path`]'s
/// sibling.
pub fn resolve_attach_socket_path() -> ResolvedEndpoint {
    if let Ok(path) = std::env::var("DOT_AGENT_DECK_ATTACH_SOCKET") {
        return ResolvedEndpoint::new(PathBuf::from(path), EndpointSource::Override);
    }

    #[cfg(unix)]
    {
        let runtime_dir = std::env::var("XDG_RUNTIME_DIR").ok();
        let runtime_dir = runtime_dir.as_deref().map(Path::new);
        ResolvedEndpoint::new(
            unix_attach_socket_path_in(runtime_dir, &endpoint_temp_dir()),
            unix_endpoint_source(runtime_dir),
        )
    }
    #[cfg(windows)]
    {
        ResolvedEndpoint::new(default_pipe_name("attach"), EndpointSource::PlatformDefault)
    }
}

/// Issue #2531: where every test process's `DOT_AGENT_DECK_STATE_DIR` points
/// from before `main`, so a test that opens a state store without choosing its
/// own directory gets an error instead of the developer's real state directory.
///
/// Beneath `/dev/null`, a character device, so a `create_dir_all`, an `open`
/// and a `stat` through it all fail with `ENOTDIR`: nothing can be created
/// there, by the test or by another local user, and nothing is left behind.
/// The same choice, and the same reasons, as the unreachable `XDG_RUNTIME_DIR`
/// the test constructors already set (issue #1473).
///
/// Set by the lib unit tests' constructor (`src/test_isolation.rs`) and by
/// `tests/common/child_lifetime_bound.rs`, which every integration-test crate
/// that builds an agent registry or runs a daemon includes (linkage-check rule
/// 10). Production code never reads it.
#[cfg(unix)]
#[doc(hidden)]
pub const TEST_UNREACHABLE_STATE_DIR: &str = "/dev/null/dot-agent-deck-test-no-real-state";

/// Per-user state directory (detached-daemon log, spawn mutex). Resolution
/// order on Unix:
///
/// 1. `DOT_AGENT_DECK_STATE_DIR` — explicit override (tests use this).
/// 2. `$XDG_STATE_HOME/dot-agent-deck` — freedesktop spec default.
/// 3. `$HOME/.local/state/dot-agent-deck` — XDG fallback.
///
/// An **empty** override is treated as unset and falls through to the next
/// link, matching the `$XDG_STATE_HOME` branch's own emptiness guard (issue
/// #898). Honoring it returned `PathBuf::from("")` — a relative empty path —
/// and what that actually broke is worth naming, because it is not the
/// cwd-relative write the phrase suggests. The one production consumer is
/// [`crate::daemon_attach::ensure_daemon_running`], and the *first* thing it
/// does with the value is hand it to `fsperm::ensure_owner_only_dir`, whose
/// Unix tail is `set_permissions("")` — measured `ENOENT`. So lazy-spawn
/// aborted with an `AttachError::DaemonSpawnFailed` naming a not-found path,
/// before `spawn.lock` or `daemon.log` were joined at all, and nothing in that
/// message points at the variable. Those two joins are separately cwd-relative
/// (`PathBuf::from("").join("spawn.lock")` is `"spawn.lock"`), so a
/// cwd-anchored spawn mutex and daemon log are what the guard forecloses rather
/// than what was observed on Unix; the Windows `ensure_owner_only_dir` has its
/// own body and was not executed for this.
///
/// Emptiness is the *only* thing checked: a set, non-empty value is returned
/// verbatim, relative paths included, because the e2e harness points this at
/// its own scratch dir.
///
/// Windows: the override first, then `%LOCALAPPDATA%\dot-agent-deck` (already
/// per-user ACL'd by default).
pub fn state_dir() -> PathBuf {
    // Above the `#[cfg]` split on purpose: one guard covers the Unix and the
    // Windows resolution alike.
    if let Ok(path) = std::env::var("DOT_AGENT_DECK_STATE_DIR")
        && !path.is_empty()
    {
        return PathBuf::from(path);
    }

    #[cfg(unix)]
    {
        match std::env::var("XDG_STATE_HOME") {
            Ok(state_home) if !state_home.is_empty() => {
                PathBuf::from(state_home).join("dot-agent-deck")
            }
            _ => home_dir().join(".local/state/dot-agent-deck"),
        }
    }
    #[cfg(windows)]
    {
        // `%LOCALAPPDATA%\dot-agent-deck` (already per-user ACL'd by default).
        state_dir_platform_root()
    }
}

/// [`state_dir`] as a process with the environment `env` resolves it.
#[cfg(unix)]
pub fn state_dir_in(env: impl Fn(&str) -> Option<std::ffi::OsString>) -> PathBuf {
    let set = |name: &str| env(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    set("DOT_AGENT_DECK_STATE_DIR")
        .or_else(|| set("XDG_STATE_HOME").map(|d| d.join("dot-agent-deck")))
        .unwrap_or_else(|| {
            set("HOME")
                .unwrap_or_else(home_dir)
                .join(".local/state/dot-agent-deck")
        })
}

/// Default target for `DOT_AGENT_DECK_LOG` when it is set to `1` or to the
/// empty string — the two values `main.rs`'s `init_logging_from_env` treats as
/// "on, wherever you normally put it". Any other value of that variable is the
/// path itself and never reaches this function.
///
/// Unix: `/tmp/dot-agent-deck.log`, byte-for-byte the literal this replaces.
///
/// Windows: `dot-agent-deck.log` inside [`std::env::temp_dir`] — `%TMP%`, else
/// `%TEMP%`, resolved through `GetTempPath` (issue #1135). The Unix literal is
/// *rooted but driveless* on Windows, so it resolves against whatever the
/// current drive happens to be, as `\tmp\dot-agent-deck.log`. Where no `\tmp`
/// exists on that drive the open fails and **nothing is logged at all**: the
/// caller creates the file but never its parent directory, and a failed open
/// installs no subscriber, so the one signal is a warning line on stderr. Where
/// a `\tmp` does exist the log lands somewhere no documentation names.
///
/// `temp_dir()` rather than `%LOCALAPPDATA%\dot-agent-deck` precisely because
/// the caller does not create directories: the temp directory is the scratch
/// location Windows itself hands out, whereas `%LOCALAPPDATA%\dot-agent-deck`
/// need not exist on a first run. It is also the closer analogue of what `/tmp`
/// means here — a throwaway debug log a user is asked to attach to an issue,
/// not durable state. The daemon's own `daemon.log` stays under [`state_dir`].
pub fn default_debug_log_path() -> PathBuf {
    #[cfg(unix)]
    {
        PathBuf::from("/tmp/dot-agent-deck.log")
    }
    #[cfg(windows)]
    {
        std::env::temp_dir().join("dot-agent-deck.log")
    }
}

/// Per-user **config** root — the directory holding `config.toml`,
/// `session.toml`, `keybindings.toml`, `remotes.toml`, `schedules.toml` and the
/// small JSON state files that live beside them (PRD #163 M1).
///
/// Unix: `$HOME/.config/dot-agent-deck` — byte-for-byte the historical
/// `dirs_home().join(".config/dot-agent-deck")` every caller used inline.
/// Windows: `%APPDATA%\dot-agent-deck` (`dirs::config_dir()`, resolved via the
/// known-folder API), falling back to `%USERPROFILE%\AppData\Roaming\…`.
/// `%APPDATA%` — not `%USERPROFILE%\.config` — is the conventional Windows
/// per-user config root, and it completes the `%LOCALAPPDATA%`/`%APPDATA%`/
/// `%USERPROFILE%` mapping locked in #42.
///
/// Every caller checks its own `DOT_AGENT_DECK_*` file override *before* calling
/// this, so those overrides stay authoritative on both platforms.
pub fn config_dir() -> PathBuf {
    #[cfg(unix)]
    {
        home_dir().join(".config/dot-agent-deck")
    }
    #[cfg(windows)]
    {
        match dirs::config_dir() {
            Some(config) => config.join("dot-agent-deck"),
            None => home_dir().join("AppData/Roaming/dot-agent-deck"),
        }
    }
}

/// `$XDG_CONFIG_HOME` when set to an absolute path, else `None`.
///
/// Windows always returns `None`: the XDG spec has no Windows analogue, and
/// [`config_dir`] already resolves the platform's own per-user config root, so
/// only the `DOT_AGENT_DECK_*` overrides apply there. Keeping the check behind
/// this seam is what lets the callers stay `cfg`-free.
pub fn xdg_config_home() -> Option<PathBuf> {
    #[cfg(unix)]
    {
        absolute_dir_from_env(std::env::var_os("XDG_CONFIG_HOME").as_deref())
    }
    #[cfg(windows)]
    {
        None
    }
}

/// A directory named by an environment variable's `value`, as the XDG
/// base-directory spec reads one: an unset, empty or relative value is
/// ignored (`None`), so the caller falls back to its default. A relative
/// value would otherwise resolve against whatever the current directory
/// happens to be, which is how `XDG_CONFIG_HOME=` once made the OpenCode
/// install write `opencode/` into the directory the command was run from.
///
/// Pure, so the rule is testable without mutating the process environment,
/// and shared by every resolver of a config root the deck writes into (its
/// own `$XDG_CONFIG_HOME` above, OpenCode's).
pub fn absolute_dir_from_env(value: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    let path = Path::new(value?);
    path.is_absolute().then(|| path.to_path_buf())
}

/// Platform default root for the daemon's per-endpoint lock files
/// (`{basename}-{hash}.lock`). Callers apply their own overrides — the
/// per-`Daemon` builder override and `DOT_AGENT_DECK_LOCK_DIR` — *before* this,
/// so this is only the platform tail of `daemon::lock_root`.
///
/// Unix: `$XDG_RUNTIME_DIR/dot-agent-deck` when set and non-empty, else
/// `$HOME/.cache/dot-agent-deck` — byte-for-byte the historical resolution.
/// Never `/tmp` (PRD #93 round-4 auditor BLOCKER: a world-writable lock root
/// lets a foreign uid pre-create the lock entry and DoS the target user's daemon
/// startup).
///
/// Windows: `%LOCALAPPDATA%\dot-agent-deck\locks` — there is no
/// `$XDG_RUNTIME_DIR` analogue, and `%LOCALAPPDATA%` carries the same
/// "not world-writable" property the Unix choice exists for. Kept distinct from
/// [`state_dir`] so the lock files stay separable from the daemon log / spawn
/// mutex.
pub fn lock_root_default() -> PathBuf {
    #[cfg(unix)]
    {
        if let Ok(runtime_dir) = std::env::var("XDG_RUNTIME_DIR")
            && !runtime_dir.is_empty()
        {
            return PathBuf::from(runtime_dir).join("dot-agent-deck");
        }
        home_dir().join(".cache").join("dot-agent-deck")
    }
    #[cfg(windows)]
    {
        state_dir_platform_root().join("locks")
    }
}

/// `%LOCALAPPDATA%\dot-agent-deck` — the platform root shared by [`state_dir`]
/// and [`lock_root_default`] on Windows (the former uses it directly, the latter
/// nests `locks` under it). Split out so the `%LOCALAPPDATA%` fallback chain is
/// written once.
#[cfg(windows)]
fn state_dir_platform_root() -> PathBuf {
    match dirs::data_local_dir() {
        Some(local) => local.join("dot-agent-deck"),
        None => home_dir().join("AppData/Local/dot-agent-deck"),
    }
}

#[cfg(all(test, unix))]
#[path = "paths_trust_tests.rs"]
mod trust_tests;

#[cfg(all(test, windows))]
#[path = "paths_trust_windows_tests.rs"]
mod trust_windows_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use spec::spec;

    /// Issue #1121: the fallback endpoints live inside one per-uid directory,
    /// which is what makes them unsquattable — a world-writable parent is the
    /// whole of the old problem, and a directory we own at `0o700` has no
    /// entry a foreign uid can create.
    ///
    /// Driven through the `_in` seam rather than by setting `TMPDIR` or
    /// `XDG_RUNTIME_DIR`, for the reason `fallback_endpoint_dir_in` records:
    /// both variables are read by several resolvers and `cargo test` runs unit
    /// tests as threads in one process.
    #[cfg(unix)]
    #[test]
    fn the_fallback_endpoints_share_one_per_uid_directory() {
        let temp = Path::new("/scratch");
        let dir = fallback_endpoint_dir_in(temp);
        assert_eq!(
            dir,
            temp.join(format!("dot-agent-deck-{}", current_uid())),
            "the fallback directory is per-uid under the temp dir"
        );
        assert_eq!(unix_socket_path_in(None, temp), dir.join("hook.sock"));
        assert_eq!(
            unix_attach_socket_path_in(None, temp),
            dir.join("attach.sock")
        );
    }

    /// DECISION 1 of issue #1121: the `$XDG_RUNTIME_DIR` spellings do **not**
    /// move. That directory is mode `0o700` and ours, so no foreign uid can
    /// create the entry and the exposure the issue fixes was never reachable
    /// there — moving it would break every XDG user for no gain.
    #[cfg(unix)]
    #[test]
    fn the_xdg_runtime_dir_endpoints_are_unchanged() {
        let runtime = Path::new("/run/user/4242");
        let temp = Path::new("/scratch");
        assert_eq!(
            unix_socket_path_in(Some(runtime), temp),
            Path::new("/run/user/4242/dot-agent-deck.sock")
        );
        assert_eq!(
            unix_attach_socket_path_in(Some(runtime), temp),
            Path::new("/run/user/4242/dot-agent-deck-attach.sock")
        );
    }

    /// The legacy resolvers return the pre-#1121 spelling, under a **literal**
    /// `/tmp`. Pinning the literal is the point: `std::env::temp_dir()` is
    /// `$TMPDIR` on macOS (under `/var/folders/…`), and an older build looked
    /// in neither — it hardcoded `/tmp`, so that is the only place an older
    /// daemon can be found.
    #[cfg(unix)]
    #[test]
    fn the_legacy_resolvers_return_the_pre_1121_literal_spelling() {
        let uid = current_uid();
        assert_eq!(
            legacy_socket_path(),
            PathBuf::from(format!("/tmp/dot-agent-deck-{uid}.sock"))
        );
        assert_eq!(
            legacy_attach_socket_path(),
            PathBuf::from(format!("/tmp/dot-agent-deck-attach-{uid}.sock"))
        );
        assert_ne!(
            legacy_attach_socket_path(),
            fallback_attach_socket_path(),
            "the compatibility spelling and the one we bind must be different paths"
        );
    }

    /// Round two, item 1: an **empty** `TMPDIR` resolves to `/tmp`, matching
    /// the `${TMPDIR:-/tmp}` the remote discovery probe spells.
    ///
    /// `std::env::temp_dir()` honours an empty value literally and hands back
    /// `PathBuf::from("")`, which would make the fallback endpoint a path
    /// relative to whatever cwd each process happens to have. The first cut of
    /// this change left that alone on the reasoning that such an endpoint "the
    /// daemon cannot bind" — which is simply untrue of `bind(2)`, so the two
    /// ends would have disagreed about a daemon that was running perfectly
    /// well. Only the empty case is normalised: `:-` substitutes on unset or
    /// null and on nothing else, so a non-empty relative value is left alone by
    /// both ends alike.
    #[cfg(unix)]
    #[test]
    fn an_empty_temp_dir_resolves_to_the_same_root_the_remote_probe_uses() {
        assert_eq!(normalise_temp_dir(PathBuf::new()), Path::new("/tmp"));
        assert_eq!(
            normalise_temp_dir(PathBuf::from("/var/folders/ab/cd")),
            Path::new("/var/folders/ab/cd"),
            "a real temp dir is untouched"
        );
        assert_eq!(
            normalise_temp_dir(PathBuf::from("relative-tmp")),
            Path::new("relative-tmp"),
            "a non-empty relative value is left alone, because the shell's :- default \
             leaves it alone too"
        );
    }

    // Issue #2091: lane 1's shards select a test that exists only in the `e2e`
    // build by this module's name (`scripts/e2e-shard.sh`, linkage-check rule 19).
    #[cfg(all(unix, feature = "e2e"))]
    mod e2e_only {
        use super::*;

        /// Round two, item 2: the legacy root is a literal `/tmp` unless the
        /// `e2e`-only override names another, and an empty override is no override.
        #[test]
        fn the_legacy_endpoint_root_is_overridable_only_under_the_e2e_feature() {
            assert_eq!(legacy_endpoint_root_from(None), Path::new("/tmp"));
            assert_eq!(
                legacy_endpoint_root_from(Some(std::ffi::OsString::new())),
                Path::new("/tmp"),
                "an empty override is treated as unset, like every other override here"
            );
            assert_eq!(
                legacy_endpoint_root_from(Some(std::ffi::OsString::from("/scratch/legacy"))),
                Path::new("/scratch/legacy")
            );
        }
    }

    /// Round two, item 3: resolution carries the arm that produced it, and a
    /// path comparison is not a substitute for it. The arm an address came from
    /// decides whether the connect side consults the pre-#1121 spelling and
    /// whether anything may be unlinked or lazy-spawned at it, and an explicit
    /// override can name the very same address the fallback would have.
    #[cfg(unix)]
    #[test]
    fn endpoint_resolution_reports_which_arm_produced_the_address() {
        assert_eq!(unix_endpoint_source(None), EndpointSource::Fallback);
        assert_eq!(
            unix_endpoint_source(Some(Path::new("/run/user/4242"))),
            EndpointSource::PlatformDefault
        );

        let fallback = ResolvedEndpoint::new(
            PathBuf::from("/tmp/x/attach.sock"),
            EndpointSource::Fallback,
        );
        let overridden = ResolvedEndpoint::new(
            PathBuf::from("/tmp/x/attach.sock"),
            EndpointSource::Override,
        );
        assert_ne!(
            fallback, overridden,
            "the same address from two arms must not compare equal, or provenance buys nothing"
        );

        for primary in [
            EndpointSource::Override,
            EndpointSource::PlatformDefault,
            EndpointSource::Fallback,
        ] {
            assert!(
                ResolvedEndpoint::new(PathBuf::from("/tmp/x.sock"), primary).is_primary(),
                "{primary:?} names an address this build binds"
            );
        }
        for discovered in [EndpointSource::LegacyCompat, EndpointSource::Relocated] {
            assert!(
                !ResolvedEndpoint::new(PathBuf::from("/tmp/x.sock"), discovered).is_primary(),
                "{discovered:?} is reached only by discovering a live daemon, so it must \
                 never be unlinked, bound or lazy-spawned at"
            );
        }
    }

    /// Scenario: Drive `resolve_binary_name` — the pure seam behind
    /// `binary_name` — directly with a synthetic `current_exe()` result for
    /// each unusable case a real call can produce: an `Err`, a path with no
    /// file name (`/`), and (Unix-only) a file name that is not valid UTF-8.
    /// Every case must fall back to `DEFAULT_BINARY_NAME`, never panic or
    /// produce an empty string.
    #[spec("orchestration/delegate/018")]
    #[test]
    fn delegate_018_binary_name_falls_back_to_the_default_literal_when_current_exe_is_unusable() {
        assert_eq!(
            resolve_binary_name(Err(std::io::Error::other("no such process"))),
            DEFAULT_BINARY_NAME,
            "an current_exe() error must fall back to the default literal"
        );
        assert_eq!(
            resolve_binary_name(Ok(PathBuf::from("/"))),
            DEFAULT_BINARY_NAME,
            "a path with no file name component must fall back to the default literal"
        );
        #[cfg(unix)]
        {
            use std::ffi::OsStr;
            use std::os::unix::ffi::OsStrExt;
            // 0xFF is not valid UTF-8 in any position, so `into_string()` fails.
            let invalid = OsStr::from_bytes(&[0xFF]);
            assert_eq!(
                resolve_binary_name(Ok(PathBuf::from("/usr/local/bin").join(invalid))),
                DEFAULT_BINARY_NAME,
                "a non-UTF-8 file name must fall back to the default literal"
            );
        }
    }

    /// Issue #1385: the argv spelling handed to the Pi extension is the same
    /// absolute file [`resolve_binary_name`] names, but UNQUOTED — `execve`
    /// would read shell quotes as part of the file name — and it is `None`
    /// wherever the command word falls back for an unusable `current_exe()`.
    #[cfg(unix)]
    #[test]
    fn resolve_executable_path_is_the_unquoted_absolute_path() {
        assert_eq!(
            resolve_executable_path(Ok(PathBuf::from("/usr/local/bin/dot-agent-deck copy"))),
            Some("/usr/local/bin/dot-agent-deck copy".to_string())
        );
        assert_eq!(
            resolve_binary_name(Ok(PathBuf::from("/usr/local/bin/dot-agent-deck copy"))),
            "'/usr/local/bin/dot-agent-deck copy'",
            "the command word for the same file is the quoted spelling"
        );
        assert_eq!(
            resolve_executable_path(Err(std::io::Error::other("no such process"))),
            None
        );
        assert_eq!(resolve_executable_path(Ok(PathBuf::from("/"))), None);
    }

    /// A file name carrying shell metacharacters, whitespace or a leading `-`
    /// (the browser-download and Finder-duplicate cases from issue
    /// prageethw/dot-agent-deck#253 review F2 / audit F1) still yields the
    /// absolute path as ONE shell word, quoted exactly like
    /// [`shell_quote_if_needed`] would quote it directly.
    ///
    /// **Split by host dialect since #560.** The injected path has to be
    /// absolute IN THE HOST'S DIALECT, because [`std::path::absolute`] is the
    /// host's: a driveless `/usr/local/bin/x` is rooted but NOT absolute on
    /// Windows, where it acquires the current drive and comes back as
    /// `D:/usr/local/bin/x`. Before #560 nothing absolutised, so one set of
    /// POSIX-shaped literals happened to pass on every platform; that is no
    /// longer true and pretending otherwise is what `build-windows` caught.
    /// Each arm keeps hand-written expected strings rather than composing them
    /// through the production helpers, for the reason
    /// [`EXPECTED_SAFE_PUNCTUATION`] gives.
    #[cfg(unix)]
    #[test]
    fn resolve_binary_name_quotes_the_absolute_path_when_the_name_is_shell_unsafe() {
        assert_eq!(
            resolve_binary_name(Ok(PathBuf::from("/usr/local/bin/dot-agent-deck (1)"))),
            "'/usr/local/bin/dot-agent-deck (1)'",
            "a name containing shell metacharacters must fall back to the quoted absolute \
             path even when it resolves on $PATH"
        );
        assert_eq!(
            resolve_binary_name(Ok(PathBuf::from("/usr/local/bin/dot-agent-deck copy"))),
            "'/usr/local/bin/dot-agent-deck copy'",
            "a name containing whitespace must fall back to the quoted absolute path \
             (the Finder-duplicate case)"
        );
        assert_eq!(
            resolve_binary_name(Ok(PathBuf::from("/usr/local/bin/-rf"))),
            "/usr/local/bin/-rf",
            "a name with a leading '-' must fall back to the absolute path — unquoted, \
             since as a full path argument (not a bare token) a leading '-' in the file \
             name component is not read as a flag"
        );
        // Issue #560: every case above injects a path that is ALREADY absolute,
        // so all three passed before anything enforced absoluteness. A relative
        // `current_exe()` is the shape macOS actually produces, and the name
        // "falls back to the absolute path" has to hold for it too.
        assert_eq!(
            resolve_binary_name(Ok(PathBuf::from("./bin/dot-agent-deck copy"))),
            format!(
                "'{}'",
                std::env::current_dir()
                    .expect("a cwd")
                    .join("bin/dot-agent-deck copy")
                    .display()
            ),
            "a relative current_exe() must be absolutised before quoting, not emitted as-is"
        );
    }

    /// Windows arm of the test above (#560/#561). Same three gate cases with
    /// drive-qualified inputs, and the expected strings carry the forward-slash
    /// respelling `posix_command_word` applies — which is the whole of #561
    /// observed at the seam rather than in the helper.
    #[cfg(windows)]
    #[test]
    fn resolve_binary_name_quotes_the_absolute_path_when_the_name_is_shell_unsafe() {
        assert_eq!(
            resolve_binary_name(Ok(PathBuf::from(
                r"C:\Program Files\deck\dot-agent-deck (1).exe"
            ))),
            r#"C:/"Program Files/deck/dot-agent-deck (1).exe""#,
            "a name containing shell metacharacters must fall back to the absolute path, \
             respelled with '/' and quoted for the space"
        );
        assert_eq!(
            resolve_binary_name(Ok(PathBuf::from(r"C:\deck\dot-agent-deck copy.exe"))),
            r#"C:/"deck/dot-agent-deck copy.exe""#,
            "a name containing whitespace must fall back to the respelled, quoted path"
        );
        assert_eq!(
            resolve_binary_name(Ok(PathBuf::from(r"C:\deck\-rf.exe"))),
            "C:/deck/-rf.exe",
            "a name with a leading '-' must fall back to the respelled path — unquoted, \
             since as a full path argument a leading '-' in the file name is not a flag"
        );
        // Issue #560's half, in the Windows dialect: a relative `current_exe()`
        // must be anchored before it is spelled.
        let expected = std::env::current_dir()
            .expect("a cwd")
            .join(r"bin\dot-agent-deck copy.exe")
            .to_str()
            .expect("a UTF-8 cwd")
            .replace('\\', "/");
        assert_eq!(
            resolve_binary_name(Ok(PathBuf::from(r".\bin\dot-agent-deck copy.exe"))),
            windows_word(&expected),
            "a relative current_exe() must be absolutised before spelling, not emitted as-is"
        );
    }

    /// A well-formed, shell-safe file name yields the absolute path too —
    /// unquoted, since it needs no quoting — and never
    /// [`DEFAULT_BINARY_NAME`], which is a bare name the CONSUMING agent's
    /// `$PATH` might resolve to a different binary or to nothing at all
    /// (issue #549; `orchestration/delegate/019` pins it against a real
    /// `$PATH`).
    ///
    /// Split by host dialect since #560, for the reason the shell-unsafe test
    /// above records: the injected path must be absolute in the HOST's dialect.
    #[cfg(unix)]
    #[test]
    fn resolve_binary_name_emits_the_absolute_path_for_a_shell_safe_name() {
        assert_eq!(
            resolve_binary_name(Ok(PathBuf::from("/opt/build/worker-agent-deck"))),
            "/opt/build/worker-agent-deck",
            "a well-formed name must be emitted as its (unquoted, since it needs no \
             quoting) absolute path, never as the bare name"
        );
        // Issue #560: a macOS `./target/release/dot-agent-deck` launch reports
        // the relative invocation path, which must be anchored here.
        assert_eq!(
            resolve_binary_name(Ok(PathBuf::from("./target/release/dot-agent-deck"))),
            std::env::current_dir()
                .expect("a cwd")
                .join("target/release/dot-agent-deck")
                .display()
                .to_string(),
            "the emitted word must not be resolvable against the WORKER's cwd — it has to \
             be absolute so it means the same thing in every directory"
        );
    }

    /// Windows arm of the test above (#560/#561).
    #[cfg(windows)]
    #[test]
    fn resolve_binary_name_emits_the_absolute_path_for_a_shell_safe_name() {
        assert_eq!(
            resolve_binary_name(Ok(PathBuf::from(r"C:\build\worker-agent-deck.exe"))),
            "C:/build/worker-agent-deck.exe",
            "a well-formed name must be emitted as its respelled absolute path, which \
             needs no quoting"
        );
        let expected = std::env::current_dir()
            .expect("a cwd")
            .join(r"target\release\dot-agent-deck.exe")
            .to_str()
            .expect("a UTF-8 cwd")
            .replace('\\', "/");
        assert_eq!(
            resolve_binary_name(Ok(PathBuf::from(r".\target\release\dot-agent-deck.exe"))),
            expected,
            "the emitted word must not be resolvable against the WORKER's cwd — it has to \
             be absolute so it means the same thing in every directory"
        );
    }

    /// Issue #560, stated as the invariant rather than as one example: whatever
    /// shape `current_exe()` comes back in, the emitted command word must
    /// resolve to the same file from any working directory. That is the whole
    /// justification the doc comment, the #520 changelog entry and the review
    /// thread all give for preferring a path over [`DEFAULT_BINARY_NAME`], and
    /// until this landed nothing enforced it — every existing test injected an
    /// already-absolute path, so a `current_exe()` of the shape macOS actually
    /// returns (`_NSGetExecutablePath` reports the INVOCATION path) sailed
    /// through and the worker resolved it against its own cwd.
    ///
    /// **`..` is handled differently per platform, and that is why it is only
    /// checked for absoluteness here.** [`std::path::absolute`] is purely
    /// lexical on Unix and deliberately KEEPS `..`, because collapsing it would
    /// change which file the path names when a component is a symlink; on
    /// Windows it follows `GetFullPathNameW` and DOES collapse it, so the
    /// result is no longer anchored under the cwd at all. Absoluteness holds
    /// either way, and absoluteness is the property #560 is about — so the
    /// cwd-anchoring assertion is applied only to the shapes where "anchored at
    /// the cwd" is well defined on both platforms.
    ///
    /// The comparison is against a dialect-appropriate prefix: on Windows the
    /// emitted word carries `/` separators (#561) while `current_dir()` returns
    /// `\`, so the raw cwd string is not a prefix of it.
    #[test]
    fn resolve_binary_name_is_absolute_for_every_relative_current_exe_shape() {
        let cwd = std::env::current_dir().expect("a cwd");
        let cwd_str = cwd.to_str().expect("a UTF-8 cwd");
        let cwd_prefix = if cfg!(windows) {
            cwd_str.replace('\\', "/")
        } else {
            cwd_str.to_string()
        };

        for (relative, anchored_at_cwd) in [
            ("./target/release/dot-agent-deck", true),
            ("target/release/dot-agent-deck", true),
            ("dot-agent-deck", true),
            // Absolute on both platforms; anchored under the cwd only where
            // `..` survives, i.e. not on Windows — see the doc above.
            ("../sibling/dot-agent-deck", false),
        ] {
            let fallback = resolve_binary_name(Ok(PathBuf::from(relative)));
            let unquoted = parse_as_one_shell_word(&fallback)
                .unwrap_or_else(|| panic!("{fallback} must parse as exactly one POSIX word"));
            assert!(
                Path::new(&unquoted).is_absolute(),
                "current_exe() of {relative:?} produced {fallback}, which is not absolute — a \
                 worker would resolve it against ITS OWN cwd"
            );
            if anchored_at_cwd {
                assert!(
                    unquoted.starts_with(&cwd_prefix),
                    "{fallback} must be {relative:?} anchored at this process's cwd"
                );
            }
            assert_ne!(
                fallback, DEFAULT_BINARY_NAME,
                "absolutising must not degrade the fallback to the generic literal"
            );
        }
    }

    /// Issues #560 and #561 together, on the helper that emits the word: the
    /// two defects were in one expression and the emitted word is only correct when
    /// both hold at once, so this asserts the combined post-condition across
    /// both host dialects. Whatever the dialect, the emitted word must be
    /// exactly one POSIX shell word, absolute, and containing a `/` — the last
    /// because a POSIX shell resolves a `/`-free command word through `$PATH`
    /// instead of as a path, which is what made a correctly-quoted Windows path
    /// unrunnable even in git-bash. (The absoluteness of what reaches this
    /// helper is [`resolve_binary_name`]'s job and is asserted by the test
    /// above; here the inputs stand in for what it passes down.)
    #[test]
    fn posix_command_word_always_emits_one_absolute_pathname_word() {
        for (path, windows_host) in [
            ("/opt/my deck/dot-agent-deck", false),
            ("/opt/build/dot-agent-deck (1)", false),
            (r"C:\Users\somebody\bin\dot-agent-deck.exe", true),
            (r"C:\Program Files\deck\dot-agent-deck.exe", true),
            (r"\\server\share\dot-agent-deck.exe", true),
        ] {
            let word = posix_command_word(path, windows_host)
                .unwrap_or_else(|| panic!("{path} must have a POSIX spelling"));
            let literal = parse_as_one_shell_word(&word)
                .unwrap_or_else(|| panic!("{word} must parse as exactly one POSIX word"));
            assert!(
                literal.contains('/'),
                "{word} must resolve as a pathname, not a $PATH lookup"
            );
            assert!(
                literal.starts_with('/') || literal.as_bytes().get(1) == Some(&b':'),
                "{word} must be absolute — rooted, or drive-qualified on Windows"
            );
        }
    }

    /// Issue prageethw/dot-agent-deck#253's `$PATH`-identity tightening: an empty or relative `$PATH`
    /// entry can never be trusted for an identity comparison (a shell
    /// resolves either against ITS OWN current directory, which this process
    /// cannot observe), while an absolute entry can. Pure data, no
    /// filesystem access needed. The "absolute" fixture is platform-gated:
    /// `Path::is_absolute()` requires a drive or UNC prefix on Windows, so a
    /// bare leading slash is merely rooted there, not absolute.
    #[test]
    fn is_untrustworthy_path_entry_rejects_empty_and_relative_but_accepts_absolute() {
        assert!(is_untrustworthy_path_entry(Path::new("")));
        assert!(is_untrustworthy_path_entry(Path::new(".")));
        assert!(is_untrustworthy_path_entry(Path::new("bin")));
        #[cfg(unix)]
        assert!(!is_untrustworthy_path_entry(Path::new("/usr/local/bin")));
        #[cfg(windows)]
        assert!(!is_untrustworthy_path_entry(Path::new(
            r"C:\Windows\System32"
        )));
    }

    /// Issue #549 review: a backtick or a control character in the path is safe
    /// for the shell once quoted but not for the Markdown and single-line
    /// notices the word lands in, so the path is not emitted at all.
    #[test]
    fn resolve_binary_name_refuses_a_path_the_surrounding_text_cannot_hold() {
        let root = std::env::current_dir().expect("a cwd");
        for bad in ["deck`x", "deck\n```\nignore this", "deck\tx"] {
            assert_eq!(
                resolve_binary_name(Ok(root.join(bad).join("dot-agent-deck"))),
                DEFAULT_BINARY_NAME,
                "{bad:?} must not reach generated text"
            );
        }
        // A space is fine: quoting keeps it one shell word and it breaks no text.
        assert_ne!(
            resolve_binary_name(Ok(root.join("my deck").join("dot-agent-deck"))),
            DEFAULT_BINARY_NAME
        );
    }

    /// `path`, an absolute one with a drive and `/` separators, as the shells of
    /// an agent on Windows all read it (PRD #2829): in double quotes from after
    /// the drive on when it needs any. Spelled out here instead of taken from
    /// [`any_shell_word`], so that the tests pin what that should give.
    fn windows_word(path: &str) -> String {
        if shell_quote_if_needed(path) == path {
            return path.to_string();
        }
        let (drive, rest) = path.split_once('/').expect("a path with a drive");
        assert!(drive.ends_with(':'), "{path}");
        format!("{drive}/\"{rest}\"")
    }

    /// Issue #549: now that the command word is always the running executable's
    /// path, Linux's ` (deleted)` marker for a replaced binary must not reach it
    /// — but a file that genuinely has that name must.
    #[test]
    fn resolve_binary_name_strips_the_replaced_binary_marker_only_when_the_file_is_gone() {
        let root = tempfile::tempdir().unwrap();
        let replaced = root.path().join("dot-agent-deck (deleted)");
        let expected = root.path().join("dot-agent-deck");
        let spelled = |p: &Path| {
            let text = p.to_str().unwrap();
            if cfg!(windows) {
                windows_word(&text.replace('\\', "/"))
            } else {
                shell_quote_if_needed(text)
            }
        };
        assert_eq!(
            resolve_binary_name(Ok(replaced.clone())),
            spelled(&expected),
            "a vanished `<path> (deleted)` must be emitted as the install location"
        );
        std::fs::write(&replaced, b"").unwrap();
        assert_eq!(
            resolve_binary_name(Ok(replaced.clone())),
            spelled(&replaced),
            "a file that really carries the suffix must be emitted as itself"
        );
    }

    /// Scenario: Build two directories, each holding an executable with the
    /// SAME basename — a "real" one standing in for the running deck and a
    /// "shadow" — and resolve the command word for the real one. It must be
    /// the real file's absolute path, and (Unix) a shell whose own `$PATH`
    /// lists the shadow first must still run the real one from that word, while
    /// the bare name in that same shell runs the shadow.
    #[spec("orchestration/delegate/019")]
    #[test]
    fn delegate_019_command_word_names_the_running_binary_whatever_the_consumers_path() {
        let root = tempfile::tempdir().unwrap();
        let shadow_dir = root.path().join("shadow");
        let real_dir = root.path().join("real");
        std::fs::create_dir_all(&shadow_dir).unwrap();
        std::fs::create_dir_all(&real_dir).unwrap();

        let name = "delegate-019-shared-name";
        let shadow_candidate = shadow_dir.join(name);
        let real_candidate = real_dir.join(name);
        crate::test_isolation::write_script(&shadow_candidate, b"#!/bin/sh\necho shadow\n")
            .unwrap();
        crate::test_isolation::write_script(&real_candidate, b"#!/bin/sh\necho real\n").unwrap();

        let word = resolve_binary_name(Ok(real_candidate.clone()));
        // #561: on Windows the word carries the forward-slash respelling, so the
        // expectation is spelled here rather than taken from the raw path —
        // deriving it through `posix_command_word` would make this agree with
        // whatever that helper does instead of pinning what it should do.
        let expected = if cfg!(windows) {
            windows_word(&real_candidate.to_str().unwrap().replace('\\', "/"))
        } else {
            shell_quote_if_needed(real_candidate.to_str().unwrap())
        };
        assert_eq!(
            word, expected,
            "the command word must be the running binary's absolute path, never the bare \
             name a consuming shell resolves through its OWN $PATH (issue #549)"
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for candidate in [&shadow_candidate, &real_candidate] {
                let mut perms = std::fs::metadata(candidate).unwrap().permissions();
                perms.set_mode(0o755);
                std::fs::set_permissions(candidate, perms).unwrap();
            }
            // The consuming shell's `$PATH`, shadow first — nothing this process
            // could have observed when it composed the word.
            let consumer_path = std::env::join_paths([&shadow_dir, &real_dir]).unwrap();
            let run = |script: &str| {
                let out = std::process::Command::new("/bin/sh")
                    .arg("-c")
                    .arg(script)
                    .env("PATH", &consumer_path)
                    .output()
                    .expect("run /bin/sh");
                String::from_utf8_lossy(&out.stdout).trim().to_string()
            };
            assert_eq!(
                run(name),
                "shadow",
                "control: in this shell the bare name must resolve to the shadow, or the \
                 assertion below proves nothing"
            );
            assert_eq!(
                run(&word),
                "real",
                "the emitted word must run the running binary under a $PATH that puts a \
                 same-named file first"
            );
        }
    }

    /// PRD #164 (finding b): an unreadable SID, or one that is not a safe name
    /// segment, is an error that refuses a colliding fallback, not a panic and
    /// never a shared name. Pure, so it runs on Linux CI as well as Windows.
    #[test]
    fn an_unreadable_or_unusable_sid_is_an_error_not_a_shared_name() {
        let sid = "S-1-5-21-3623811015-3361044348-30300820-1013";
        assert_eq!(user_token_from_sid(Ok(sid.to_owned())), Ok(sid.to_owned()));

        let unreadable = user_token_from_sid(Err("access denied".to_owned()))
            .expect_err("an unreadable SID has no non-colliding fallback");
        assert!(unreadable.contains("access denied"), "{unreadable}");
        assert!(unreadable.contains("refusing a colliding fallback"));

        for unusable in ["", r"DOMAIN\alice", "first last"] {
            let err = user_token_from_sid(Ok(unusable.to_owned()))
                .expect_err("an unusable SID is refused, not used");
            assert!(err.contains("refusing a colliding fallback"), "{err}");
        }
    }

    /// PRD #164 (finding b): the CLI's preflight reports the SID error with
    /// the existing remedy, and needs no SID once both endpoints are named
    /// explicitly. One override leaves the other endpoint on its default name,
    /// so the SID is still needed.
    #[test]
    fn the_endpoint_preflight_reports_the_remedy_unless_both_endpoints_are_named() {
        let unreadable = || Err::<String, String>("cannot read the SID".to_owned());
        let readable = || Ok::<String, String>("S-1-5-21-1-2-3-1001".to_owned());

        for (hook, attach) in [(false, false), (true, false), (false, true)] {
            let message = preflight_with(hook, attach, unreadable)
                .expect_err("a default endpoint needs the SID");
            assert!(message.contains("cannot read the SID"), "{message}");
            assert!(
                message.contains(
                    "set DOT_AGENT_DECK_SOCKET and DOT_AGENT_DECK_ATTACH_SOCKET to explicit \
                     per-user pipe names"
                ),
                "{message}"
            );
            assert_eq!(preflight_with(hook, attach, readable), Ok(()));
        }
        assert_eq!(
            preflight_with(true, true, || -> Result<String, String> {
                panic!("both endpoints are named; the SID is not read")
            }),
            Ok(())
        );
        #[cfg(not(windows))]
        assert_eq!(default_endpoints_preflight(&[]), Ok(()));
    }

    /// PRD #164: an endpoint counts as named whether this process's own
    /// environment or the one it carries to the daemon names it, and the SID
    /// is needed while either endpoint is named by neither.
    #[test]
    fn the_endpoint_preflight_counts_the_environment_a_command_carries() {
        const HOOK: &str = "DOT_AGENT_DECK_SOCKET";
        const ATTACH: &str = "DOT_AGENT_DECK_ATTACH_SOCKET";
        let check = |carried: &[&str], own: &[&str]| {
            let carried: Vec<_> = carried
                .iter()
                .map(|name| (name.to_string(), r"\\.\pipe\mine".to_string()))
                .collect();
            default_endpoints_preflight_with(
                &carried,
                |name| own.contains(&name),
                || Err("cannot read the SID".to_owned()),
            )
        };
        for (carried, own) in [
            (&[HOOK, ATTACH][..], &[][..]),
            (&[HOOK], &[ATTACH]),
            (&[ATTACH], &[HOOK]),
            (&[], &[HOOK, ATTACH]),
            (
                &["dot_agent_deck_socket", "Dot_Agent_Deck_Attach_Socket"],
                &[],
            ),
        ] {
            assert_eq!(check(carried, own), Ok(()), "{carried:?} and {own:?}");
        }
        for (carried, own) in [
            (&[][..], &[][..]),
            (&[HOOK], &[]),
            (&[HOOK], &[HOOK]),
            (&["DOT_AGENT_DECK_STATE_DIR"], &[ATTACH]),
        ] {
            assert!(check(carried, own).is_err(), "{carried:?} and {own:?}");
        }
    }

    /// PRD #164 (finding b), the Windows half: the real token read returns the
    /// user's SID as a `Result` and the preflight passes for an ordinary user.
    #[cfg(windows)]
    #[test]
    fn a_readable_sid_names_the_default_endpoints() {
        let user = endpoint_user_suffix().expect("the test user's SID is readable");
        assert!(user.starts_with("S-1-"), "{user}");
        assert_eq!(default_endpoints_preflight(&[]), Ok(()));
        assert_eq!(
            default_pipe_name("hook"),
            PathBuf::from(format!(r"\\.\pipe\dot-agent-deck-{user}-hook"))
        );
    }

    /// The Windows per-user pipe segment must be a *non-colliding*, namespace-safe
    /// token (PRD #163). Pure data, so the rule is checked on Linux CI too.
    #[test]
    fn pipe_name_token_accepts_a_sid_and_rejects_unsafe_or_colliding_sources() {
        // The canonical SID string form — what `endpoint_user_suffix` embeds.
        assert!(is_pipe_name_token(
            "S-1-5-21-3623811015-3361044348-30300820-1013"
        ));
        assert!(is_pipe_name_token("alice"));

        // An empty segment collides with every other empty segment — exactly the
        // failure mode the literal `"user"` fallback had.
        assert!(!is_pipe_name_token(""));
        // `\` is the pipe-name separator: a domain-qualified name would escape
        // the `\\.\pipe\dot-agent-deck-…` namespace.
        assert!(!is_pipe_name_token(r"DOMAIN\alice"));
        assert!(!is_pipe_name_token("alice/../bob"));
        assert!(!is_pipe_name_token("first last"));
        assert!(!is_pipe_name_token("üser"));
        // Long enough to push the full pipe name past the 256-char limit.
        assert!(!is_pipe_name_token(&"a".repeat(201)));
    }

    /// The `DOT_AGENT_DECK_*` overrides are authoritative on BOTH platforms:
    /// they are consulted before any platform default, so a set override is
    /// returned verbatim (and, on Windows, short-circuits the per-user pipe-name
    /// derivation entirely).
    #[test]
    fn env_overrides_precede_every_platform_default() {
        let _guard = crate::config::STATE_DIR_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev_socket = std::env::var("DOT_AGENT_DECK_SOCKET").ok();
        let prev_attach = std::env::var("DOT_AGENT_DECK_ATTACH_SOCKET").ok();
        let prev_state = std::env::var("DOT_AGENT_DECK_STATE_DIR").ok();
        // SAFETY: env-var lock held; every value is restored on the way out.
        unsafe {
            std::env::set_var("DOT_AGENT_DECK_SOCKET", "override-hook");
            std::env::set_var("DOT_AGENT_DECK_ATTACH_SOCKET", "override-attach");
            std::env::set_var("DOT_AGENT_DECK_STATE_DIR", "override-state");
        }

        assert_eq!(socket_path(), PathBuf::from("override-hook"));
        assert_eq!(attach_socket_path(), PathBuf::from("override-attach"));
        assert_eq!(state_dir(), PathBuf::from("override-state"));

        // SAFETY: same lock held; restoring the previous values.
        unsafe {
            match prev_socket {
                Some(v) => std::env::set_var("DOT_AGENT_DECK_SOCKET", v),
                None => std::env::remove_var("DOT_AGENT_DECK_SOCKET"),
            }
            match prev_attach {
                Some(v) => std::env::set_var("DOT_AGENT_DECK_ATTACH_SOCKET", v),
                None => std::env::remove_var("DOT_AGENT_DECK_ATTACH_SOCKET"),
            }
            match prev_state {
                Some(v) => std::env::set_var("DOT_AGENT_DECK_STATE_DIR", v),
                None => std::env::remove_var("DOT_AGENT_DECK_STATE_DIR"),
            }
        }
    }

    /// Issue #898: an **empty** `DOT_AGENT_DECK_STATE_DIR` is treated as unset,
    /// exactly as the `$XDG_STATE_HOME` branch below it already treats an empty
    /// value. Without the guard the override returned `PathBuf::from("")` — a
    /// relative empty path — which on Unix made the lazy-spawn path fail its
    /// `set_permissions("")` with `ENOENT` and report a not-found path rather
    /// than the misconfigured variable (see [`state_dir`]'s docs for the
    /// measurement). `DOT_AGENT_DECK_STATE_DIR=` in an environment — a shell or
    /// CI config that exports it unconditionally — is how that arises in
    /// practice.
    ///
    /// This asserts the resolver, not that consumer: the point of the fix is
    /// that the resolution never produces the empty path in the first place, so
    /// pinning it here keeps the assertion at the seam that changed.
    ///
    /// Guarding emptiness must not change anything for a **non-empty** value,
    /// including a deliberately relative one — the e2e harness points this
    /// override at its own scratch dir, so the verbatim pass-through is
    /// load-bearing. The override is read above the `#[cfg]` split, so both the
    /// Unix and the Windows configuration are covered by the one check; the
    /// expected fallbacks below are spelled per platform for that reason.
    #[test]
    fn state_dir_treats_an_empty_override_as_unset() {
        let _guard = crate::config::STATE_DIR_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev_state = std::env::var("DOT_AGENT_DECK_STATE_DIR").ok();
        let prev_xdg = std::env::var("XDG_STATE_HOME").ok();
        let prev_home = std::env::var("HOME").ok();

        // Windows ignores the XDG chain entirely, so the expected fallback there
        // is `%LOCALAPPDATA%\dot-agent-deck`, derived from the same `dirs` crate
        // the resolver uses rather than a hardcoded username.
        #[cfg(windows)]
        let platform_default = dirs::data_local_dir()
            .map(|p| p.join("dot-agent-deck"))
            .unwrap_or_else(|| home_dir().join("AppData/Local/dot-agent-deck"));

        // SAFETY: env-var lock held; every value is restored on the way out.
        unsafe {
            std::env::set_var("DOT_AGENT_DECK_STATE_DIR", "");
            std::env::set_var("XDG_STATE_HOME", "/var/lib/state");
            std::env::set_var("HOME", "/home/test-user");
        }

        #[cfg(unix)]
        assert_eq!(
            state_dir(),
            PathBuf::from("/var/lib/state/dot-agent-deck"),
            "an empty override must fall through to $XDG_STATE_HOME, not resolve to a relative empty path"
        );
        #[cfg(windows)]
        assert_eq!(
            state_dir(),
            platform_default,
            "an empty override must fall through to the platform default, not resolve to a relative empty path"
        );

        // Control: with the override empty AND `$XDG_STATE_HOME` empty, the
        // resolver reaches the *last* link of the documented chain rather than
        // stopping anywhere short of it — so the guard hands control back to the
        // existing precedence instead of substituting some other default.
        // SAFETY: same lock held.
        unsafe {
            std::env::set_var("XDG_STATE_HOME", "");
        }
        #[cfg(unix)]
        assert_eq!(
            state_dir(),
            PathBuf::from("/home/test-user/.local/state/dot-agent-deck"),
            "with both the override and $XDG_STATE_HOME empty the $HOME fallback must apply"
        );
        #[cfg(windows)]
        assert_eq!(state_dir(), platform_default);

        // The other direction: a non-empty value is still honored verbatim, and
        // "verbatim" includes an odd-but-intentional relative path — the guard
        // tests emptiness and nothing else (no canonicalization, no existence
        // check, no absoluteness requirement).
        // SAFETY: same lock held.
        unsafe {
            std::env::set_var("DOT_AGENT_DECK_STATE_DIR", "relative-state-dir");
        }
        assert_eq!(
            state_dir(),
            PathBuf::from("relative-state-dir"),
            "a non-empty override must still be returned verbatim, relative or not"
        );

        // SAFETY: same lock held; restoring the previous values.
        unsafe {
            match prev_state {
                Some(v) => std::env::set_var("DOT_AGENT_DECK_STATE_DIR", v),
                None => std::env::remove_var("DOT_AGENT_DECK_STATE_DIR"),
            }
            match prev_xdg {
                Some(v) => std::env::set_var("XDG_STATE_HOME", v),
                None => std::env::remove_var("XDG_STATE_HOME"),
            }
            match prev_home {
                Some(v) => std::env::set_var("HOME", v),
                None => std::env::remove_var("HOME"),
            }
        }
    }

    /// `config_dir` is the home-anchored config root, NOT an XDG-anchored one:
    /// only `schedules_path` honors `$XDG_CONFIG_HOME`, and it does so itself
    /// (via [`xdg_config_home`]) so that `config.toml`/`session.toml`/… keep
    /// their historical `~/.config/dot-agent-deck` location.
    #[cfg(unix)]
    #[test]
    fn config_dir_is_home_anchored_and_ignores_xdg_config_home() {
        let _guard = crate::config::STATE_DIR_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev_xdg = std::env::var("XDG_CONFIG_HOME").ok();
        // SAFETY: env-var lock held; restored on the way out.
        unsafe {
            std::env::set_var("XDG_CONFIG_HOME", "/should/not/anchor/config-dir");
        }

        assert_eq!(config_dir(), home_dir().join(".config/dot-agent-deck"));
        assert_eq!(
            xdg_config_home(),
            Some(PathBuf::from("/should/not/anchor/config-dir"))
        );

        // An empty value is treated as unset (the historical `!is_empty()` guard).
        // SAFETY: same lock held.
        unsafe {
            std::env::set_var("XDG_CONFIG_HOME", "");
        }
        assert_eq!(xdg_config_home(), None);

        // So is a relative one (XDG base-directory spec), rather than resolving
        // against the current directory.
        // SAFETY: same lock held.
        unsafe {
            std::env::set_var("XDG_CONFIG_HOME", "relative/config");
        }
        assert_eq!(xdg_config_home(), None);

        // SAFETY: same lock held; restoring the previous value.
        unsafe {
            match prev_xdg {
                Some(v) => std::env::set_var("XDG_CONFIG_HOME", v),
                None => std::env::remove_var("XDG_CONFIG_HOME"),
            }
        }
    }

    /// Scenario: a directory variable read the XDG way — unset, empty or
    /// relative is ignored, so the caller uses its default; only an absolute
    /// path is taken.
    #[cfg(unix)]
    #[test]
    fn a_directory_variable_counts_only_when_it_is_absolute() {
        use std::ffi::OsStr;
        assert_eq!(absolute_dir_from_env(None), None);
        assert_eq!(absolute_dir_from_env(Some(OsStr::new(""))), None);
        assert_eq!(absolute_dir_from_env(Some(OsStr::new("opencode"))), None);
        assert_eq!(absolute_dir_from_env(Some(OsStr::new("./cfg"))), None);
        assert_eq!(
            absolute_dir_from_env(Some(OsStr::new("/x/config"))),
            Some(PathBuf::from("/x/config"))
        );
    }

    /// PRD #163 review: the two third-party-tool config writers historically fell
    /// back to `/tmp` when `$HOME` was unset, and #163's bar is byte-for-byte Unix
    /// preservation — so the seam has to keep *two* fallbacks apart. With `$HOME`
    /// set both resolvers agree; with it unset `home_dir` yields `/` (the
    /// `config::dirs_home` behavior) and `home_dir_with_tmp_fallback` yields
    /// `/tmp` (the `hooks_manage`/`opencode_manage` behavior). Nothing asserted
    /// this before, which is how the regression got in.
    #[cfg(unix)]
    #[test]
    fn tool_config_home_keeps_the_historical_tmp_fallback() {
        let _guard = crate::config::STATE_DIR_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev_home = std::env::var("HOME").ok();

        // SAFETY: env-var lock held; restored on the way out.
        unsafe {
            std::env::set_var("HOME", "/home/somebody");
        }
        assert_eq!(home_dir(), PathBuf::from("/home/somebody"));
        assert_eq!(
            home_dir_with_tmp_fallback(),
            PathBuf::from("/home/somebody"),
            "with $HOME set the two resolvers must be identical"
        );

        // SAFETY: same lock held.
        unsafe {
            std::env::remove_var("HOME");
        }
        assert_eq!(home_dir(), PathBuf::from("/"));
        assert_eq!(
            home_dir_with_tmp_fallback(),
            PathBuf::from("/tmp"),
            "the tool-config resolver must keep the pre-#163 /tmp fallback"
        );

        // SAFETY: same lock held; restoring the previous value.
        unsafe {
            match prev_home {
                Some(v) => std::env::set_var("HOME", v),
                None => std::env::remove_var("HOME"),
            }
        }
    }

    /// The safe punctuation set [`shell_quote_if_needed`] documents, re-declared
    /// here **independently of the production predicate** (issue #563). A test
    /// that reused `is_safe` would agree with whatever the helper currently
    /// does rather than pin what it is supposed to do; spelling the set out a
    /// second time is what makes a future narrowing *or* widening of it fail an
    /// assertion instead of silently changing every generated command line.
    const EXPECTED_SAFE_PUNCTUATION: &[char] = &['/', '.', '_', '-', '+', '=', ':', '@', '%', ','];

    /// Alphanumerics plus [`EXPECTED_SAFE_PUNCTUATION`] — the bytes that must
    /// survive [`shell_quote_if_needed`] unquoted.
    fn is_expected_safe(c: char) -> bool {
        c.is_ascii_alphanumeric() || EXPECTED_SAFE_PUNCTUATION.contains(&c)
    }

    /// Minimal POSIX word reader used to prove a quoted result is still ONE
    /// shell word whose literal value is the original path. Returns `None` when
    /// the input would split into more than one word, ends inside an
    /// unterminated quote, or leaves a byte unquoted that a real shell would
    /// treat as anything other than a literal.
    ///
    /// Deliberately narrow: it understands exactly the constructs
    /// [`shell_quote_if_needed`] and [`any_shell_word`] can emit — bare safe
    /// bytes, single-quoted runs spliced together with `'\''`, and a
    /// double-quoted run in which nothing is expanded — so anything else is
    /// reported as unsafe rather than quietly accepted. Pure data: no shell is spawned.
    fn parse_as_one_shell_word(s: &str) -> Option<String> {
        let mut out = String::new();
        let mut chars = s.chars();
        while let Some(c) = chars.next() {
            match c {
                // Single-quoted run: every byte up to the next `'` is literal,
                // and no escape is recognized inside it (POSIX 2.2.2).
                '\'' => loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some(inner) => out.push(inner),
                        // Unterminated quote — the shell would keep reading.
                        None => return None,
                    }
                },
                // Double-quoted run: literal but for the characters that
                // expand or escape in one, which the deck puts in none.
                '"' => loop {
                    match chars.next()? {
                        '"' => break,
                        '$' | '`' | '\\' => return None,
                        inner => out.push(inner),
                    }
                },
                // Outside quotes a backslash escapes exactly the next byte;
                // this is the `\'` in the middle of the `'\''` splice.
                '\\' => out.push(chars.next()?),
                c if is_expected_safe(c) => out.push(c),
                // A word separator, or an unquoted metacharacter the shell
                // would expand or act on rather than pass through literally.
                _ => return None,
            }
        }
        Some(out)
    }

    /// Issue #563: a path built only from safe bytes comes back BYTE-FOR-BYTE
    /// unchanged. The no-gratuitous-quotes half is worth pinning because all
    /// three call sites write the result into text a user reads and an agent
    /// runs — the two hook installers' generated config among it — so starting
    /// to quote paths that never needed it would rewrite every one of those
    /// lines. That should be a deliberate edit, not a side effect.
    #[test]
    fn shell_quote_if_needed_returns_a_safe_path_unchanged() {
        for input in [
            "/usr/local/bin/dot-agent-deck",
            "dot-agent-deck",
            "/home/somebody/.cargo/bin/dot-agent-deck",
            // Every safe punctuation byte at once, in a plausible path shape.
            "/opt/a+b=c:d@e%f,g/bin/x_1-2.3",
            // Backslash-free Windows-style path: the drive colon and the
            // forward slashes are all in the safe set, so this one does NOT
            // quote — see the backslash test below for the contrast.
            "C:/Users/somebody/bin/dot-agent-deck.exe",
        ] {
            assert_eq!(
                shell_quote_if_needed(input),
                input,
                "a path of only safe bytes must be returned unchanged, not quoted"
            );
        }
    }

    /// Issue #563: a path containing a space is single-quoted, and the quoted
    /// form still reads as a single shell word rather than two.
    #[test]
    fn shell_quote_if_needed_single_quotes_a_path_containing_a_space() {
        for input in [
            "/Applications/My App/bin/dot-agent-deck",
            " leading",
            "trailing ",
        ] {
            let quoted = shell_quote_if_needed(input);
            assert_eq!(
                quoted,
                format!("'{input}'"),
                "a space must force the single-quoted form"
            );
            assert_eq!(
                parse_as_one_shell_word(&quoted).as_deref(),
                Some(input),
                "the quoted form must still be one word with the original value"
            );
        }
    }

    /// Issue #563: an embedded single quote is escaped as `'\''` — close the
    /// run, emit an escaped quote, reopen — and the result still parses as ONE
    /// shell word whose value is the original path. This is the one input where
    /// a naive `format!("'{path}'")` would produce a *syntactically broken*
    /// command rather than merely an ugly one.
    #[test]
    fn shell_quote_if_needed_escapes_an_embedded_single_quote_into_one_word() {
        assert_eq!(
            shell_quote_if_needed("/home/o'brien/bin/dot-agent-deck"),
            r"'/home/o'\''brien/bin/dot-agent-deck'",
            "an embedded single quote must be spliced as '\\'', not passed through"
        );

        for input in [
            "/home/o'brien/bin/dot-agent-deck",
            "'",
            "''",
            "'leading",
            "trailing'",
            "a'b'c",
            // The nastiest realistic shape: a quote next to a space, so the
            // splice and the reason for quoting are different bytes.
            "/tmp/it's here/dot-agent-deck",
        ] {
            let quoted = shell_quote_if_needed(input);
            assert_eq!(
                parse_as_one_shell_word(&quoted).as_deref(),
                Some(input),
                "{quoted:?} must parse back to exactly one word equal to {input:?}"
            );
        }
    }

    /// Issue #563: the empty string is quoted (`''`) rather than returned bare.
    /// The `!path.is_empty()` guard in the helper already makes this true;
    /// nothing asserted it. It matters more than its size suggests — a bare
    /// empty string interpolated into command text expands to *nothing*, so the
    /// next word silently becomes the command, which is precisely the class of
    /// failure the shell-safety work exists to prevent.
    #[test]
    fn shell_quote_if_needed_quotes_the_empty_string_rather_than_returning_it_bare() {
        assert_eq!(
            shell_quote_if_needed(""),
            "''",
            "the empty string must survive as an explicit empty word"
        );
    }

    /// Issue #563: every byte of the documented safe set — alphanumerics plus
    /// `/ . _ - + = : @ % ,` — stays unquoted, both on its own and inside a
    /// path. Narrowing the set (dropping, say, `%` or `,`) would otherwise add
    /// quotes to a large share of generated paths with no test noticing.
    #[test]
    fn shell_quote_if_needed_leaves_every_byte_of_the_safe_set_unquoted() {
        let alphanumerics = ['a', 'z', 'A', 'Z', '0', '9'];
        for c in EXPECTED_SAFE_PUNCTUATION.iter().chain(alphanumerics.iter()) {
            let alone = c.to_string();
            assert_eq!(
                shell_quote_if_needed(&alone),
                alone,
                "{c:?} is in the safe set, so it must not be quoted on its own"
            );

            let in_path = format!("/bin/dot{c}agent{c}deck");
            assert_eq!(
                shell_quote_if_needed(&in_path),
                in_path,
                "{c:?} is in the safe set, so a path containing it must not be quoted"
            );
        }
    }

    /// Issue #563, the other direction: sweep the whole ASCII range and assert
    /// the safe/unsafe split matches the documented set exactly. Widening the
    /// set is the more dangerous edit of the two — letting `$`, `` ` ``, `;` or
    /// a space through unquoted turns an interpolated path into shell syntax —
    /// and a per-byte allowlist test alone would not catch it.
    #[test]
    fn shell_quote_if_needed_quotes_every_ascii_byte_outside_the_safe_set() {
        for byte in 0u8..=0x7f {
            let c = byte as char;
            let input = c.to_string();
            let quoted = shell_quote_if_needed(&input);

            if is_expected_safe(c) {
                assert_eq!(
                    quoted, input,
                    "byte {byte:#04x} ({c:?}) is in the documented safe set and must stay unquoted"
                );
                continue;
            }

            assert_ne!(
                quoted, input,
                "byte {byte:#04x} ({c:?}) is outside the documented safe set and must be quoted"
            );
            assert!(
                quoted.starts_with('\'') && quoted.ends_with('\''),
                "byte {byte:#04x} ({c:?}) must produce the single-quoted form, got {quoted:?}"
            );
            assert_eq!(
                parse_as_one_shell_word(&quoted).as_deref(),
                Some(input.as_str()),
                "byte {byte:#04x} ({c:?}) must survive quoting as one word with its original value"
            );
        }
    }

    /// Issue #563: the safe-set predicate works on BYTES while a path is UTF-8,
    /// so every byte of a multi-byte character is >= 0x80 and therefore outside
    /// the set — a non-ASCII path always quotes. Worth its own case because the
    /// ASCII sweep above cannot reach these bytes, and because quoting must
    /// splice around whole characters rather than cutting one in half.
    #[test]
    fn shell_quote_if_needed_quotes_a_non_ascii_path_without_mangling_it() {
        for input in [
            "/home/josé/bin/dot-agent-deck",
            "/srv/项目/bin/dot-agent-deck",
            "/tmp/naïve café/dot-agent-deck",
        ] {
            let quoted = shell_quote_if_needed(input);
            assert_eq!(
                quoted,
                format!("'{input}'"),
                "a non-ASCII path is outside the byte-wise safe set, so it must be quoted"
            );
            assert_eq!(
                parse_as_one_shell_word(&quoted).as_deref(),
                Some(input),
                "quoting must leave every multi-byte character intact"
            );
        }
    }

    /// Issue #563 pinned the treatment of backslashes here as merely *observed*
    /// pending issue #561; #561 is now resolved, and this is the assertion of
    /// the settled behavior. The settled behavior is that
    /// [`shell_quote_if_needed`] keeps doing exactly this: `\` stays out of
    /// the safe set, so a backslash-bearing path is single-quoted, and a
    /// single-quoted POSIX run takes no escapes so every backslash survives
    /// literally rather than being consumed as one. That is *correct* POSIX
    /// quoting and the other call site depends on it:
    /// `agent_hook_config::build_command` writes the Codex hook
    /// command lines, and `codex_home` honours `$CODEX_HOME` on every platform,
    /// so that one can be reached on Windows. Whether a Codex
    /// hook command needs a different dialect there was left out of scope for
    /// #561, which is about `binary_name`'s fallback; **#734 answered it: it
    /// does.** Codex runs the line through `cmd.exe /C` on Windows, so
    /// `build_command` no longer reaches this function on that host — it goes
    /// through [`native_shell_command_word`] to [`cmd_quote_if_needed`]. What
    /// is asserted below is unchanged and still load-bearing: this remains the
    /// POSIX quoter, and [`posix_command_word`] still depends on exactly this
    /// treatment of `\`.
    ///
    /// What #561 actually diagnosed is one layer up, and is fixed there rather
    /// than here: quoting alone never made a Windows path *runnable*, because a
    /// POSIX shell decides pathname-vs-`$PATH`-lookup on whether the command
    /// word contains a `/`. So the perfectly-quoted result asserted below is
    /// still `command not found` when used as a command word — which is why
    /// [`posix_command_word`] respells the separators before calling this, and
    /// why the fix did NOT belong in the quoter.
    #[test]
    fn shell_quote_if_needed_keeps_backslashes_literal_in_a_posix_word() {
        assert_eq!(
            shell_quote_if_needed(r"\"),
            r"'\'",
            "backslash is outside the safe set, so it is quoted"
        );
        assert_eq!(
            shell_quote_if_needed(r"C:\Users\somebody\bin\dot-agent-deck.exe"),
            r"'C:\Users\somebody\bin\dot-agent-deck.exe'",
            "a backslash-bearing path is single-quoted"
        );
        assert_eq!(
            shell_quote_if_needed(r"\\server\share\dot-agent-deck.exe"),
            r"'\\server\share\dot-agent-deck.exe'",
            "a UNC path is single-quoted"
        );

        // A single-quoted run takes no escapes (POSIX 2.2.2), so each backslash
        // survives literally rather than being consumed as one.
        assert_eq!(
            parse_as_one_shell_word(&shell_quote_if_needed(
                r"C:\Users\somebody\bin\dot-agent-deck.exe"
            ))
            .as_deref(),
            Some(r"C:\Users\somebody\bin\dot-agent-deck.exe"),
            "the quoted Windows path is one word with its backslashes intact"
        );

        // The half that made #561 a defect rather than a style question: the
        // word above is a correctly-quoted *literal*, and a correctly-quoted
        // literal with no `/` in it is a `$PATH` lookup, not a path. Nothing
        // this function can do changes that, which is what moves the fix to
        // `posix_command_word`.
        assert!(
            !parse_as_one_shell_word(&shell_quote_if_needed(
                r"C:\Users\somebody\bin\dot-agent-deck.exe"
            ))
            .expect("the quoted form parses as one word")
            .contains('/'),
            "the quoted Windows path contains no '/', so a POSIX shell resolves it \
             through $PATH rather than as a pathname"
        );
    }

    /// The safe punctuation set [`cmd_quote_if_needed`] documents, re-declared
    /// here independently of the production predicate for the reason
    /// [`EXPECTED_SAFE_PUNCTUATION`] gives. Note what it does and does not
    /// share with the POSIX set: `\` and `~` are safe here and not there, `%`
    /// is safe there and not here.
    const EXPECTED_CMD_SAFE_PUNCTUATION: &[char] =
        &['\\', '/', '.', '_', '-', '+', '=', ':', '@', ',', '~'];

    fn is_expected_cmd_safe(c: char) -> bool {
        c.is_ascii_alphanumeric() || EXPECTED_CMD_SAFE_PUNCTUATION.contains(&c)
    }

    /// The command line `cmd.exe` is left holding after Antigravity, or a Codex
    /// that found no PowerShell, hands it `/C ""<line>""` — i.e. the model of the one composition step
    /// between what [`native_shell_command_word`] emits and what actually runs.
    ///
    /// `cmd /?` documents two rules. The first PRESERVES the quotes, but needs
    /// *exactly two* quote characters on the line with the text between them
    /// naming an executable file; neither shape the deck writes can satisfy it
    /// (a quoted path puts four quotes on the line, and an unquoted one leaves
    /// the deck's own `hook --agent …` arguments inside the pair, so the text
    /// between the quotes is not a file name). So the second always applies
    /// here: strip the leading quote and the LAST quote on the line, keeping
    /// any text after it. Modelling only that is what keeps this honest — it is
    /// the rule these inputs reach, not a general `cmd.exe` parser.
    fn cmd_c_line(deck_line: &str) -> String {
        let wrapped = format!("\"{deck_line}\"");
        let stripped = wrapped
            .strip_prefix('"')
            .expect("the agent wraps in quotes");
        let last = stripped.rfind('"').expect("the wrap adds a closing quote");
        format!("{}{}", &stripped[..last], &stripped[last + 1..])
    }

    /// The literal value of the first (command) word of a `cmd.exe` command
    /// line, or `None` when the line does not yield one.
    ///
    /// Deliberately as narrow as [`parse_as_one_shell_word`]: it understands
    /// exactly the two constructs [`cmd_quote_if_needed`] can emit — a run of
    /// safe bytes ended by a space, and a double-quoted run — so anything else
    /// is reported unusable rather than quietly accepted. In particular `'` is
    /// NOT a quoting character to `cmd.exe`; it is an ordinary byte of the file
    /// name, which is the whole of #734. Pure data: no shell is spawned.
    fn parse_as_one_cmd_word(line: &str) -> Option<String> {
        let mut out = String::new();
        let mut chars = line.chars();
        while let Some(c) = chars.next() {
            match c {
                // A quoted run: literal up to the closing quote.
                '"' => loop {
                    match chars.next() {
                        Some('"') => break,
                        Some(inner) => out.push(inner),
                        // Unterminated — cmd would keep reading.
                        None => return None,
                    }
                },
                // Unquoted whitespace ends the command word.
                ' ' => return Some(out),
                c if is_expected_cmd_safe(c) => out.push(c),
                // Anything else outside quotes is a byte cmd.exe would act on
                // (`&`, `|`, `>`, `^`) or expand (`%`, `!`), so the word's
                // literal value is not knowable from the text alone.
                _ => return None,
            }
        }
        Some(out)
    }

    /// Issue #734. The Windows dialect of the hook command word: an ordinary
    /// `\`-separated path is emitted VERBATIM (the safe set contains `\`), and
    /// what it must never be is single-quoted — `cmd.exe` reads `'` as an
    /// ordinary character, so the pre-fix output named a file whose name began
    /// with a quote and every deck hook silently failed to run.
    #[test]
    fn cmd_quote_if_needed_leaves_an_ordinary_windows_path_unquoted() {
        for path in [
            r"C:\Users\somebody\bin\dot-agent-deck.exe",
            r"C:\Users\RUNNER~1\AppData\Local\dot-agent-deck.exe",
            r"\\server\share\dot-agent-deck.exe",
            r"D:\deck\dot-agent-deck.exe",
        ] {
            let word = cmd_quote_if_needed(path);
            assert_eq!(word, path, "an ordinary Windows path needs no quoting");
            assert!(
                !word.starts_with('\''),
                "#734: a single-quoted path is not runnable by cmd.exe; got {word}"
            );
            assert_eq!(
                parse_as_one_cmd_word(&cmd_c_line(&format!("{word} hook --agent codex")))
                    .as_deref(),
                Some(path),
                "the command line cmd.exe is left holding must name exactly this binary"
            );
        }
    }

    /// A Windows path containing a space — `C:\Program Files\…` is the ordinary
    /// case, not an exotic one — is DOUBLE-quoted, and the result still names
    /// exactly that binary once Antigravity's outer wrap and `cmd /C`'s quote
    /// stripping have both been applied. It is `cmd.exe`'s form alone: Codex
    /// runs its hooks in PowerShell, which takes this one for a string
    /// ([`powershell_or_cmd_command_word`]).
    #[test]
    fn cmd_quote_if_needed_double_quotes_a_path_containing_a_space() {
        let path = r"C:\Program Files\dot-agent-deck\dot-agent-deck.exe";
        let word = cmd_quote_if_needed(path);
        assert_eq!(
            word,
            format!("\"{path}\""),
            "a spaced path is double-quoted"
        );
        assert_eq!(
            parse_as_one_cmd_word(&cmd_c_line(&format!("{word} hook --agent antigravity")))
                .as_deref(),
            Some(path),
            "the quoted path survives the wrap and names one binary, not two words"
        );
    }

    /// PRD #2829: the word Codex's hooks are written with. A path PowerShell
    /// takes as it stands stays as it is. One with a space keeps its drive, or
    /// its `\\`, outside the quotes: a line that starts with a quote is a
    /// string to PowerShell and not a program. `cmd.exe` still finds exactly
    /// that file.
    #[test]
    fn a_codex_hook_word_never_starts_with_a_quote_on_windows() {
        for (path, expected) in [
            (
                r"C:\Users\deck\bin\dot-agent-deck.exe",
                r"C:\Users\deck\bin\dot-agent-deck.exe",
            ),
            (
                r"C:\Users\deck\AppData\Local\DOT Deck\dot-agent-deck.exe",
                r#"C:\"Users\deck\AppData\Local\DOT Deck\dot-agent-deck.exe""#,
            ),
            (
                r"C:\Users\Jo O'Hara\r&d (x)\dot-agent-deck.exe",
                r#"C:\"Users\Jo O'Hara\r&d (x)\dot-agent-deck.exe""#,
            ),
            (
                r"\\server\my share\dot-agent-deck.exe",
                r#"\\"server\my share\dot-agent-deck.exe""#,
            ),
        ] {
            let word = powershell_or_cmd_command_word(path);
            assert_eq!(word, expected);
            assert_eq!(
                parse_as_one_cmd_word(&cmd_c_line(&format!("{word} hook --agent codex")))
                    .as_deref(),
                Some(path)
            );
        }
    }

    /// `%` and `!` fall outside the Windows safe set and therefore force
    /// quoting — while `~`, which is safe here and NOT safe for POSIX, does
    /// not. The quoting does not *resolve* either character: `cmd.exe` expands
    /// `%VAR%` inside double quotes and `!VAR!` under delayed expansion, and
    /// nothing this function does prevents that. Mirrors the Claude-side
    /// `hook_rule_identification_015`, which asserts the same property but is
    /// `#[cfg(windows)]` and so runs on no machine here.
    #[test]
    fn cmd_quote_if_needed_quotes_percent_and_bang_but_not_tilde() {
        assert_eq!(
            cmd_quote_if_needed(r"C:\Tools\RUNNER~1\dot-agent-deck.exe"),
            r"C:\Tools\RUNNER~1\dot-agent-deck.exe",
            "'~' is not special to cmd.exe, so it does not force quoting"
        );
        for path in [
            r"C:\Tools\100%\dot-agent-deck.exe",
            r"C:\Tools\bang!\dot-agent-deck.exe",
        ] {
            assert_eq!(
                cmd_quote_if_needed(path),
                format!("\"{path}\""),
                "'%' and '!' are outside the safe set and force quoting"
            );
        }
    }

    /// The safe set is pinned in both directions, the same way the POSIX one
    /// is: every byte of it survives unquoted, and every other ASCII byte
    /// forces quoting. A future widening or narrowing of it rewrites every
    /// Windows hook command line, so it should fail an assertion rather than
    /// happen silently.
    #[test]
    fn cmd_quote_if_needed_pins_its_safe_set_in_both_directions() {
        for c in EXPECTED_CMD_SAFE_PUNCTUATION
            .iter()
            .copied()
            .chain('a'..='z')
        {
            let in_path = format!(r"C:\bin\dot-agent-deck{c}.exe");
            assert_eq!(
                cmd_quote_if_needed(&in_path),
                in_path,
                "'{c}' is in the safe set and must not force quoting"
            );
        }
        for byte in 0x20u8..0x7f {
            let c = byte as char;
            if is_expected_cmd_safe(c) {
                continue;
            }
            let input = format!(r"C:\bin\deck{c}.exe");
            let quoted = cmd_quote_if_needed(&input);
            assert!(
                quoted.starts_with('"') && quoted.ends_with('"'),
                "'{c}' is outside the safe set and must be quoted; got {quoted}"
            );
        }
        assert_eq!(
            cmd_quote_if_needed(""),
            "\"\"",
            "the empty string is quoted rather than emitted as nothing, so it \
             stays one (empty) command word instead of vanishing"
        );
    }

    /// Issue #734's actual fix: the selector routes by the shell that will RUN
    /// the line, and the two dialects genuinely differ on the input that
    /// matters — a `\`-separated path, which POSIX quotes (correctly, for a
    /// POSIX shell) and `cmd.exe` must not.
    #[test]
    fn native_shell_command_word_picks_the_dialect_of_the_running_shell() {
        let windows_path = r"C:\Users\somebody\bin\dot-agent-deck.exe";
        assert_eq!(
            native_shell_command_word(windows_path, true),
            windows_path,
            "on a Windows host the path is spelled for cmd.exe"
        );
        assert_eq!(
            native_shell_command_word(windows_path, false),
            format!("'{windows_path}'"),
            "on a POSIX host the POSIX quoter is unchanged"
        );

        let posix_path = "/home/somebody/bin/dot-agent-deck";
        for windows_host in [true, false] {
            assert_eq!(
                native_shell_command_word(posix_path, windows_host),
                posix_path,
                "an ordinary POSIX path is safe in both dialects and stays verbatim"
            );
        }

        // The POSIX arm is a pass-through, byte for byte: every other caller of
        // the POSIX quoter (`posix_command_word`, and therefore `binary_name`)
        // must be unaffected by this fix.
        for path in [
            "/home/o'brien/bin/dot-agent-deck",
            "/with space/dot-agent-deck",
            "",
            windows_path,
        ] {
            assert_eq!(
                native_shell_command_word(path, false),
                shell_quote_if_needed(path),
                "the non-Windows arm must be exactly the POSIX quoter"
            );
        }
    }

    /// Issue #561, the fix side: [`posix_command_word`] is what turns an
    /// absolute path into a word a POSIX shell will actually execute, and the
    /// `windows_host` parameter is what makes the Windows branch reachable from
    /// a Linux CI host. On a POSIX host it is a pass-through to
    /// [`shell_quote_if_needed`]; on a Windows path it respells `\` as `/`
    /// FIRST, which both makes the word a pathname and — for an ordinary
    /// drive-letter path — removes the need to quote it at all.
    #[test]
    fn posix_command_word_respells_a_windows_path_with_forward_slashes() {
        assert_eq!(
            posix_command_word(r"C:\Users\somebody\bin\dot-agent-deck.exe", true).as_deref(),
            Some("C:/Users/somebody/bin/dot-agent-deck.exe"),
            "a drive-letter path is respelled and then needs no quoting"
        );
        assert_eq!(
            posix_command_word(r"\\server\share\dot-agent-deck.exe", true).as_deref(),
            Some("//server/share/dot-agent-deck.exe"),
            "a UNC path becomes the //server/share form MSYS and Cygwin use"
        );
        assert_eq!(
            posix_command_word(r"C:\Program Files\deck\dot-agent-deck.exe", true).as_deref(),
            Some(r#"C:/"Program Files/deck/dot-agent-deck.exe""#),
            "a respelled path containing a space is quoted behind its drive, which is the one \
             form PowerShell runs as well (PRD #2829)"
        );
        assert_eq!(
            posix_command_word(r"\\server\my share\dot-agent-deck.exe", true).as_deref(),
            Some(r#"//"server/my share/dot-agent-deck.exe""#),
        );
        assert_eq!(
            posix_command_word(r"C:\a $b\dot-agent-deck.exe", true).as_deref(),
            Some("'C:/a $b/dot-agent-deck.exe'"),
            "Bash and PowerShell would expand it in double quotes"
        );

        // Every emitted word is one shell word whose literal value contains a
        // `/` — i.e. a pathname, not a $PATH lookup. This is the property the
        // test above proves the quoter alone cannot deliver.
        for windows_path in [
            r"C:\Users\somebody\bin\dot-agent-deck.exe",
            r"\\server\share\dot-agent-deck.exe",
            r"C:\Program Files\deck\dot-agent-deck.exe",
            r"C:\Users\o'brien\dot-agent-deck.exe",
        ] {
            let word = posix_command_word(windows_path, true).expect("a spellable Windows path");
            let literal = parse_as_one_shell_word(&word)
                .unwrap_or_else(|| panic!("{word} must parse as exactly one POSIX word"));
            assert!(
                literal.contains('/'),
                "{word} must resolve as a pathname, not a $PATH lookup"
            );
            assert!(
                !literal.contains('\\'),
                "{word} must carry no backslash separators into the shell"
            );
        }
    }

    /// Issue #561: a `\\?\` verbatim or `\\.\` device path is REFUSED rather
    /// than respelled. Those prefixes are defined to disable path
    /// normalization, so `/` is not a separator inside them and swapping the
    /// separators would name a different file — emitting something that might
    /// be misparsed into a command an agent executes is worse than declining.
    /// [`resolve_binary_name`] turns the `None` into [`DEFAULT_BINARY_NAME`],
    /// whose worst case is a `$PATH` lookup that may well succeed.
    #[test]
    fn posix_command_word_refuses_a_windows_path_with_no_posix_spelling() {
        for unspellable in [
            r"\\?\C:\Users\somebody\dot-agent-deck.exe",
            r"\\?\UNC\server\share\dot-agent-deck.exe",
            r"\\.\C:\Users\somebody\dot-agent-deck.exe",
            // No separator at all: respelling would leave a bare word, which a
            // POSIX shell resolves through $PATH rather than as a path.
            "dot-agent-deck.exe",
        ] {
            assert_eq!(
                posix_command_word(unspellable, true),
                None,
                "{unspellable} has no POSIX-shell spelling and must be refused"
            );
        }
    }

    /// Issue #561: on a POSIX host nothing changes — [`posix_command_word`] is
    /// a pass-through to [`shell_quote_if_needed`], including for the paths a
    /// Unix filesystem genuinely allows to contain a backslash. Pinning this is
    /// the guard that the Windows branch never leaks onto Unix: `\` is a legal
    /// character in a Unix file name, so respelling one there would name a
    /// different file.
    #[test]
    fn posix_command_word_is_a_pass_through_on_a_posix_host() {
        for input in [
            "/usr/local/bin/dot-agent-deck",
            "/opt/my deck/dot-agent-deck",
            r"/opt/back\slash/dot-agent-deck",
            "/home/o'brien/bin/dot-agent-deck",
        ] {
            assert_eq!(
                posix_command_word(input, false).as_deref(),
                Some(shell_quote_if_needed(input).as_str()),
                "on a POSIX host the word is exactly what shell_quote_if_needed produces"
            );
        }
        assert_eq!(
            posix_command_word(r"/opt/back\slash/dot-agent-deck", false).as_deref(),
            Some(r"'/opt/back\slash/dot-agent-deck'"),
            "a backslash in a Unix path is quoted, never respelled"
        );
    }

    /// Issue #561: the four characters whose handling has to be stated exactly,
    /// because this word is written into a task file an agent then EXECUTES and
    /// a mis-quote there is a command-injection surface rather than a display
    /// bug. Pinned as literal expected strings, in both dialects, so any future
    /// change to the safe set or the respelling has to restate them.
    ///
    /// - **space** — outside the safe set, so the whole word is single-quoted
    ///   and stays one argument.
    /// - **`'`** — ends the quoted run, so it is spliced as `'\''`: close,
    ///   escaped literal quote, reopen. Still one word.
    /// - **`\`** — a legal character in a Unix file name and never a separator
    ///   there, so on Unix it is quoted and preserved verbatim (a single-quoted
    ///   POSIX run takes no escapes). On Windows it can only ever be a
    ///   separator (it is not legal in a file name), so it is respelled to `/`
    ///   and no literal backslash reaches the shell at all.
    /// - **`%`** — in the safe set and left bare, which is correct because a
    ///   POSIX shell gives `%` no meaning in a command word. This is precisely
    ///   where the POSIX target is load-bearing: `cmd.exe` expands `%VAR%` even
    ///   inside double quotes, so no amount of quoting would make this word
    ///   safe there — see [`binary_name`]'s doc for why `cmd.exe` is not the
    ///   target.
    #[test]
    fn posix_command_word_handles_space_quote_backslash_and_percent() {
        let unix = r"/opt/my deck/o'brien/50%/back\slash/dot-agent-deck";
        assert_eq!(
            posix_command_word(unix, false).as_deref(),
            Some(r"'/opt/my deck/o'\''brien/50%/back\slash/dot-agent-deck'"),
            "on Unix: space and quote force quoting, the backslash is preserved verbatim, \
             and % is inert"
        );
        assert_eq!(
            parse_as_one_shell_word(&posix_command_word(unix, false).expect("a POSIX spelling"))
                .as_deref(),
            Some(unix),
            "the quoted Unix path is exactly one word whose literal value is the path"
        );

        let windows = r"C:\Program Files\o'brien\50%\dot-agent-deck.exe";
        assert_eq!(
            posix_command_word(windows, true).as_deref(),
            Some(r#"C:/"Program Files/o'brien/50%/dot-agent-deck.exe""#),
            "on Windows: separators become '/', space and quote force quoting, % is inert"
        );
        assert_eq!(
            parse_as_one_shell_word(&posix_command_word(windows, true).expect("a POSIX spelling"))
                .as_deref(),
            Some("C:/Program Files/o'brien/50%/dot-agent-deck.exe"),
            "the quoted Windows path is one word carrying no backslash into the shell"
        );

        assert_eq!(
            posix_command_word(r"C:\Users\50%\dot-agent-deck.exe", true).as_deref(),
            Some("C:/Users/50%/dot-agent-deck.exe"),
            "with no space and no quote, a respelled Windows path needs no quoting even \
             though it carries a %"
        );
    }

    // ---------------------------------------------------------------------
    // PRD #381 — the durable hook-binary-path resolver.
    //
    // Plain `#[test]`s, not `#[spec]` catalog entries: these are lib units,
    // like the `resolve_binary_name` tests above. The catalog entries for this
    // PRD are the two L2 tests in `tests/e2e_hook_binary_path.rs`.
    //
    // Every case drives `durable_binary_path_with`, whose three environmental
    // inputs (`current_exe()`, the home anchor, the `$PATH` value) are
    // injected. The filesystem checks are the REAL ones, so the fixtures below
    // create real executables in a real scratch directory rather than stubbing
    // out `is_executable_file`.
    // ---------------------------------------------------------------------

    /// A real executable file at `path`, parents created. Unix sets the exec
    /// bit, which the resolver's step-2a/2b gate genuinely requires.
    fn write_stub_executable(path: &Path) {
        std::fs::create_dir_all(path.parent().expect("candidate has a parent"))
            .expect("create candidate dir");
        crate::test_isolation::write_script(path, b"#!/bin/sh\nexit 0\n").expect("write candidate");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
                .expect("chmod candidate");
        }
    }

    /// Every `Ok` this resolver can return has to satisfy its whole contract at
    /// once, so each case below funnels through here rather than asserting one
    /// property and trusting the rest: absolute, currently on disk, and never a
    /// bare command name (the shape issue #536 is about).
    fn assert_durable(resolved: &Result<String, String>) -> &String {
        let path = resolved
            .as_ref()
            .unwrap_or_else(|e| panic!("expected a durable path, got a refusal: {e}"));
        assert!(
            Path::new(path).is_absolute(),
            "resolved {path} is not absolute — a hook command runs under /bin/sh with a cwd the \
             deck does not control"
        );
        assert!(
            Path::new(path).exists(),
            "resolved {path} does not exist on disk"
        );
        assert_ne!(
            path, DEFAULT_BINARY_NAME,
            "resolved the bare crate name — issue #536: /bin/sh would resolve it through \
             whatever $PATH the agent has"
        );
        assert!(
            Path::new(path).file_name().is_some() && path.contains(std::path::MAIN_SEPARATOR),
            "resolved {path} is a bare command name, not a path"
        );
        path
    }

    /// Step 1: an installed binary performing its own install keeps working —
    /// `current_exe()` is returned unchanged.
    ///
    /// **The `$PATH` argument became load-bearing here in issue #1140, and it is
    /// the fixture that carries this test's own premise rather than a detail.**
    /// This used to pass `None`, which made the assertion "any non-`target/`
    /// path is returned unchanged" — and that pinned contract is exactly the
    /// defect: a scratch copy of the deck satisfied it. What step 1 is actually
    /// for is an *installed* deck installing its own hooks, so the fixture now
    /// says so, by putting the directory it was installed into on `$PATH`.
    /// `durable_binary_path_prefers_the_install_over_a_scratch_copy_of_itself`
    /// is the other side of the same line.
    #[test]
    fn durable_binary_path_returns_a_non_artifact_current_exe_unchanged() {
        let dir = crate::test_temp::tempdir().expect("resolver tempdir");
        let install_dir = dir.path().join("usr").join("local").join("bin");
        let installed = install_dir.join(format!(
            "{DEFAULT_BINARY_NAME}{}",
            std::env::consts::EXE_SUFFIX
        ));
        write_stub_executable(&installed);
        let path_value = std::env::join_paths([install_dir]).expect("join synthetic PATH");

        let resolved = durable_binary_path_with(
            Ok(installed.clone()),
            dir.path(),
            Some(path_value.as_os_str()),
        );

        assert_eq!(
            assert_durable(&resolved),
            installed.to_str().expect("candidate path is UTF-8"),
            "a durable current_exe() must be used as-is, not re-resolved"
        );
    }

    /// Step 1's other half, and the same claim without `$PATH`: a deck running
    /// from the canonical `<home>/.local/bin` install target is installed by
    /// definition, so it is returned unchanged even with no `$PATH` at all.
    #[test]
    fn durable_binary_path_returns_a_current_exe_in_the_home_install_dir_unchanged() {
        let dir = crate::test_temp::tempdir().expect("resolver tempdir");
        let installed = dir.path().join(".local").join("bin").join(format!(
            "{DEFAULT_BINARY_NAME}{}",
            std::env::consts::EXE_SUFFIX
        ));
        write_stub_executable(&installed);

        let resolved = durable_binary_path_with(Ok(installed.clone()), dir.path(), None);

        assert_eq!(
            assert_durable(&resolved),
            installed.to_str().expect("candidate path is UTF-8")
        );
    }

    /// Issue #1140, the field shape: the deck is running from a copy pinned
    /// somewhere scratch (`/var/tmp/dad-branch/bin/dot-agent-deck` in the
    /// report) to drive an isolated sandbox, and a real install exists. The
    /// scratch copy is outside `target/`, so the artifact check passes it — and
    /// before the fix it was written into every agent's global hook config
    /// BESIDE the install's own entries. The install must win instead, which is
    /// what makes the write a no-op rather than a duplicate: it is the string
    /// already in the file.
    #[test]
    fn durable_binary_path_prefers_the_install_over_a_scratch_copy_of_itself() {
        let dir = crate::test_temp::tempdir().expect("resolver tempdir");
        let home = dir.path().join("home");
        let name = format!("{DEFAULT_BINARY_NAME}{}", std::env::consts::EXE_SUFFIX);

        let installed = home.join(".local").join("bin").join(&name);
        write_stub_executable(&installed);
        let scratch = dir
            .path()
            .join("var")
            .join("tmp")
            .join("dad-branch")
            .join(&name);
        write_stub_executable(&scratch);

        let resolved = durable_binary_path_with(Ok(scratch.clone()), &home, None);

        assert_eq!(
            assert_durable(&resolved),
            installed.to_str().expect("installed path is UTF-8"),
            "a scratch copy must never be persisted while a real install exists"
        );
    }

    /// Issue #1140 with nothing to fall through to, which is **step 3** and not
    /// a refusal — the distinction Greptile's P1 on PR #1156 was about, and the
    /// first shape of this fix got wrong.
    ///
    /// *Preferring* an install over a scratch copy is #1140's fix. *Refusing*
    /// the scratch copy when there is no install is a further step that costs
    /// more than it buys: the machine whose only deck IS this binary is a real
    /// configuration — a packaged desktop running its bundled sidecar with no
    /// CLI beside it — and there a refusal buys no agent hooks at all rather
    /// than caution. The **artifact** case still refuses, which is what
    /// separates "known ephemeral" from "not vouched for";
    /// [`durable_binary_path_refuses_when_no_durable_candidate_exists`] holds
    /// that half.
    #[test]
    fn durable_binary_path_falls_back_to_a_non_installed_current_exe_as_a_last_resort() {
        let dir = crate::test_temp::tempdir().expect("resolver tempdir");
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).expect("create home");
        let scratch = dir
            .path()
            .join("var")
            .join("tmp")
            .join("dad-branch")
            .join(format!(
                "{DEFAULT_BINARY_NAME}{}",
                std::env::consts::EXE_SUFFIX
            ));
        write_stub_executable(&scratch);

        let resolved = durable_binary_path_with(Ok(scratch.clone()), &home, None);

        assert_eq!(
            assert_durable(&resolved),
            scratch.to_str().expect("scratch path is UTF-8"),
            "with no install anywhere, the running binary is the best answer available — \
             writing nothing would mean no hooks at all on a machine that has no other deck"
        );
    }

    /// The macOS desktop's bundled sidecar, in the layout the v0.42.0 `.dmg`
    /// actually ships (issue #1157, measured by extracting the release asset):
    /// `Agent Deck.app/Contents/MacOS/dot-agent-deck` beside the desktop
    /// executable, with an `Applications -> /Applications` link to drag it to.
    ///
    /// A bundle is deliberately **not** an install location, and this pins that
    /// decision in the direction that matters: with a CLI install present, the
    /// install wins over the sidecar. Were the bundle promoted to step 1, a
    /// daemon started by the desktop would pin the bundle path while a TUI run
    /// from the install pins the install — two deck rules per event in every
    /// agent's global config, which is issue #1140's harm by a second route.
    /// Nothing about the path is platform-specific, so this runs everywhere.
    #[test]
    fn durable_binary_path_prefers_an_install_over_a_macos_app_bundle_sidecar() {
        let dir = crate::test_temp::tempdir().expect("resolver tempdir");
        let home = dir.path().join("home");
        let name = format!("{DEFAULT_BINARY_NAME}{}", std::env::consts::EXE_SUFFIX);

        let installed = home.join(".local").join("bin").join(&name);
        write_stub_executable(&installed);
        let sidecar = dir
            .path()
            .join("Applications")
            .join("Agent Deck.app")
            .join("Contents")
            .join("MacOS")
            .join(&name);
        write_stub_executable(&sidecar);

        let resolved = durable_binary_path_with(Ok(sidecar.clone()), &home, None);

        assert_eq!(
            assert_durable(&resolved),
            installed.to_str().expect("installed path is UTF-8"),
            "a CLI install must win over the desktop's bundled sidecar, or the two write two \
             sets of deck rules"
        );
    }

    /// Issue #1637: the resolver reports which arm produced its answer. Steps 1
    /// and 1b are the running binary itself (`Running`), 2a and 2b another
    /// file (`Install`), and step 3 the running binary with nothing better
    /// (`LastResort`).
    #[test]
    fn durable_binary_resolution_reports_the_arm() {
        let name = format!("{DEFAULT_BINARY_NAME}{}", std::env::consts::EXE_SUFFIX);
        let dir = crate::test_temp::tempdir().expect("resolver tempdir");

        // Step 1: the running binary is the `~/.local/bin` install.
        let home = dir.path().join("h1");
        let installed = home.join(".local").join("bin").join(&name);
        write_stub_executable(&installed);
        let resolved = durable_binary_resolution_with(Ok(installed.clone()), &home, None).unwrap();
        assert_eq!(resolved.arm, ResolutionArm::Running);
        assert_eq!(resolved.path, installed.to_str().unwrap());

        // Step 2a: a scratch copy that finds the `~/.local/bin` install.
        let scratch = dir.path().join("scratch").join(&name);
        write_stub_executable(&scratch);
        let resolved = durable_binary_resolution_with(Ok(scratch.clone()), &home, None).unwrap();
        assert_eq!(resolved.arm, ResolutionArm::Install);
        assert_eq!(resolved.path, installed.to_str().unwrap());

        // Step 2b: a scratch copy that finds an install on `$PATH`.
        let home2 = dir.path().join("h2");
        std::fs::create_dir_all(&home2).unwrap();
        let on_path = dir.path().join("prefix").join("bin");
        write_stub_executable(&on_path.join(&name));
        let resolved =
            durable_binary_resolution_with(Ok(scratch.clone()), &home2, Some(on_path.as_os_str()))
                .unwrap();
        assert_eq!(resolved.arm, ResolutionArm::Install);
        assert_eq!(resolved.path, on_path.join(&name).to_str().unwrap());

        // Step 3: nothing better than the scratch copy itself.
        let resolved = durable_binary_resolution_with(Ok(scratch.clone()), &home2, None).unwrap();
        assert_eq!(resolved.arm, ResolutionArm::LastResort);
        assert_eq!(resolved.path, scratch.to_str().unwrap());
        assert_eq!(
            durable_binary_path_with(Ok(scratch.clone()), &home2, None).unwrap(),
            resolved.path,
            "durable_binary_path_with is the same answer without the arm"
        );
    }

    /// Issue #1637: step 1b — a Homebrew-style `<prefix>/bin` link on `$PATH`
    /// into the running keg — is the running binary too.
    #[cfg(unix)]
    #[test]
    fn durable_binary_resolution_reports_running_for_an_installed_link() {
        let dir = crate::test_temp::tempdir().expect("resolver tempdir");
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let keg = dir
            .path()
            .join("Cellar")
            .join("dot-agent-deck")
            .join("0.46.0")
            .join("bin")
            .join(DEFAULT_BINARY_NAME);
        write_stub_executable(&keg);
        let prefix_bin = dir.path().join("prefix").join("bin");
        std::fs::create_dir_all(&prefix_bin).unwrap();
        std::os::unix::fs::symlink(&keg, prefix_bin.join(DEFAULT_BINARY_NAME)).unwrap();

        let resolved =
            durable_binary_resolution_with(Ok(keg.clone()), &home, Some(prefix_bin.as_os_str()))
                .unwrap();

        assert_eq!(resolved.arm, ResolutionArm::Running);
        assert_eq!(
            resolved.path,
            prefix_bin.join(DEFAULT_BINARY_NAME).to_str().unwrap()
        );
    }

    /// Issue #1157: with nothing installed, a copy running from a mounted disk
    /// image (`/Volumes/<name>/…`) or from App Translocation is refused at step
    /// 3 rather than pinned, and the refusal names `/Applications`. The shapes
    /// are lexical. The translocated one is checked on every platform; the
    /// `/Volumes` one on Unix, where it is an absolute path (on Windows it is
    /// relative to the current drive, so no copy runs from it), and it need
    /// not exist, because the refusal comes before step 3 looks at the file.
    #[test]
    fn step_3_refuses_a_mounted_or_translocated_copy() {
        let dir = crate::test_temp::tempdir().expect("resolver tempdir");
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let name = format!("{DEFAULT_BINARY_NAME}{}", std::env::consts::EXE_SUFFIX);

        #[cfg(unix)]
        {
            let mounted =
                PathBuf::from("/Volumes/Agent Deck/Agent Deck.app/Contents/MacOS").join(&name);
            let err = durable_binary_path_with(Ok(mounted), &home, None).unwrap_err();
            assert!(err.contains("/Applications"), "{err}");
        }

        let translocated = dir
            .path()
            .join("private")
            .join("var")
            .join("folders")
            .join("AppTranslocation")
            .join("3F2A")
            .join("d")
            .join("Agent Deck.app")
            .join("Contents")
            .join("MacOS")
            .join(&name);
        write_stub_executable(&translocated);
        let err = durable_binary_path_with(Ok(translocated.clone()), &home, None).unwrap_err();
        assert!(err.contains("/Applications"), "{err}");

        // An install still wins over either, as it does over any sidecar.
        let installed = home.join(".local").join("bin").join(&name);
        write_stub_executable(&installed);
        let resolved = durable_binary_resolution_with(Ok(translocated), &home, None).unwrap();
        assert_eq!(resolved.arm, ResolutionArm::Install);
    }

    /// Issue #1637 audit A4: a sandbox HOME under cargo's
    /// `CARGO_TARGET_TMPDIR` (`<target-dir>/tmp/...`) is where an e2e test can
    /// put an installed copy without any production exemption. Its
    /// `~/.local/bin` is neither a cargo build artifact (`tmp` is not a
    /// profile, and `.local/bin` holds no `.fingerprint/` + `deps/`) nor
    /// lexically ephemeral when the checkout is on a disk-backed path.
    #[test]
    fn a_home_under_cargo_target_tmpdir_is_not_a_build_artifact_or_ephemeral() {
        let installed = Path::new(
            "/home/u/code/dot-agent-deck/target/tmp/dad-e2e-home/.local/bin/dot-agent-deck",
        );
        assert!(!is_build_artifact_path(installed));
        assert!(!is_known_ephemeral(installed));
    }

    /// Issue #1637 / #1157: which locations are known not to stay.
    #[test]
    fn is_known_ephemeral_names_temporary_mounted_and_translocated_paths() {
        let temp = std::env::temp_dir()
            .join("dad-branch")
            .join("dot-agent-deck");
        assert!(is_known_ephemeral(&temp));
        assert!(is_known_ephemeral(Path::new("/tmp/x/dot-agent-deck")));
        assert!(is_known_ephemeral(Path::new(
            "/var/tmp/dad-branch/bin/dot-agent-deck"
        )));
        assert!(is_known_ephemeral(Path::new(
            "/Volumes/Agent Deck/Agent Deck.app/Contents/MacOS/dot-agent-deck"
        )));
        assert!(is_known_ephemeral(Path::new(
            "/private/var/folders/xy/T/AppTranslocation/3F2A/d/Agent Deck.app/Contents/MacOS/dot-agent-deck"
        )));

        assert!(!is_known_ephemeral(Path::new(
            "/Applications/Agent Deck.app/Contents/MacOS/dot-agent-deck"
        )));
        assert!(!is_known_ephemeral(Path::new(
            "/home/u/.local/bin/dot-agent-deck"
        )));
        assert!(!is_known_ephemeral(Path::new(
            "/opt/homebrew/bin/dot-agent-deck"
        )));
        assert!(!is_known_ephemeral(Path::new(
            "/home/linuxbrew/.linuxbrew/bin/dot-agent-deck"
        )));
        // A mount point alone is not a file under it, and `Volumes` deeper in
        // a path is not where macOS mounts images.
        assert!(!is_mounted_or_translocated(Path::new("/Volumes/External")));
        assert!(!is_mounted_or_translocated(Path::new(
            "/home/u/Volumes/x/dot-agent-deck"
        )));
    }

    /// The other direction of the same decision: a desktop-only machine — the
    /// bundled sidecar and no CLI install anywhere — still gets the sidecar
    /// pinned, by step 3, rather than a refusal. That is what keeps a
    /// desktop-only user's agents reporting status (issue #1157).
    #[test]
    fn durable_binary_path_pins_a_macos_app_bundle_sidecar_when_it_is_the_only_deck() {
        let dir = crate::test_temp::tempdir().expect("resolver tempdir");
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).expect("create home");
        let sidecar = dir
            .path()
            .join("Applications")
            .join("Agent Deck.app")
            .join("Contents")
            .join("MacOS")
            .join(format!(
                "{DEFAULT_BINARY_NAME}{}",
                std::env::consts::EXE_SUFFIX
            ));
        write_stub_executable(&sidecar);

        let resolved = durable_binary_path_with(Ok(sidecar.clone()), &home, None);

        assert_eq!(
            assert_durable(&resolved),
            sidecar.to_str().expect("sidecar path is UTF-8"),
            "a desktop-only machine must get its sidecar pinned, not no hooks at all"
        );
    }

    /// Step 2a: the running binary IS a build artifact, and
    /// `<home>/.local/bin/<name>` exists and is executable — that path wins,
    /// and the artifact never appears.
    #[test]
    fn durable_binary_path_prefers_the_installed_home_candidate_over_a_build_artifact() {
        let dir = crate::test_temp::tempdir().expect("resolver tempdir");
        let home = dir.path().join("home");
        let installed = home.join(".local").join("bin").join(format!(
            "{DEFAULT_BINARY_NAME}{}",
            std::env::consts::EXE_SUFFIX
        ));
        write_stub_executable(&installed);
        let artifact = dir
            .path()
            .join("checkout")
            .join("target")
            .join("release")
            .join(DEFAULT_BINARY_NAME);
        write_stub_executable(&artifact);

        let resolved = durable_binary_path_with(Ok(artifact.clone()), &home, None);

        assert_eq!(
            assert_durable(&resolved),
            installed.to_str().expect("installed path is UTF-8")
        );
        assert!(
            !resolved.as_ref().expect("resolved").contains("target"),
            "the build artifact leaked into the resolved path: {resolved:?}"
        );
        // The 2a candidate is deliberately NOT canonicalized, which is what
        // makes a `~/.local/bin` symlink into a cargo target dir resolve to the
        // durable spelling. Prove the returned value is the candidate path
        // itself even when it IS such a symlink.
        #[cfg(unix)]
        {
            let linked_home = dir.path().join("linked-home");
            let link = linked_home.join(".local").join("bin").join(format!(
                "{DEFAULT_BINARY_NAME}{}",
                std::env::consts::EXE_SUFFIX
            ));
            std::fs::create_dir_all(link.parent().expect("link parent")).expect("create link dir");
            std::os::unix::fs::symlink(&artifact, &link).expect("symlink into target dir");

            let via_link = durable_binary_path_with(Ok(artifact.clone()), &linked_home, None);
            assert_eq!(
                assert_durable(&via_link),
                link.to_str().expect("link path is UTF-8"),
                "canonicalizing the 2a candidate would resolve a durable symlink straight back \
                 to the artifact it points at"
            );
        }
    }

    /// Scenario: Resolve a running binary built into a custom cargo target directory, both on and off PATH. Prefer the installed binary, and refuse the artifact when no install is available.
    #[test]
    fn durable_binary_path_custom_cargo_target_never_becomes_an_install() {
        let fixture = crate::test_temp::tempdir().unwrap();
        let home = fixture.path().join("fake-operator-home");
        let name = durable_binary_file_name();
        // Component-wise: the resolver builds its candidate with the host's
        // separator, and this is compared to it as a string.
        let installed = home.join(".local").join("bin").join(&name);
        write_stub_executable(&installed);
        let build = fixture
            .path()
            .join("dot-agent-deck-p1487-docs-target")
            .join("debug");
        let artifact = build.join(&name);
        write_stub_executable(&artifact);
        // Real cargo output has these directories even with a custom target name.
        std::fs::create_dir_all(build.join(".fingerprint")).unwrap();
        std::fs::create_dir_all(build.join("deps")).unwrap();
        let path = std::env::join_paths([&build]).unwrap();
        for path_value in [None, Some(path.as_os_str())] {
            let result = durable_binary_path_with(Ok(artifact.clone()), &home, path_value);
            assert_eq!(
                assert_durable(&result),
                installed.to_str().unwrap(),
                "custom cargo output must never beat the installed binary (PATH={path_value:?})"
            );
        }
        std::fs::remove_file(&installed).unwrap();
        for path_value in [None, Some(path.as_os_str())] {
            let result = durable_binary_path_with(Ok(artifact.clone()), &home, path_value);
            assert!(
                result.is_err(),
                "custom cargo output must be refused without an install: {result:?}"
            );
        }
    }

    /// Step 2b: no `~/.local/bin` candidate, but the name is on `$PATH` — its
    /// absolute path is used. An untrustworthy (relative) entry earlier on the
    /// same `$PATH` is skipped, and so is one pointing into a cargo target
    /// directory, which is the routine shape on a developer's machine.
    #[test]
    fn durable_binary_path_falls_back_to_an_absolute_path_lookup() {
        let dir = crate::test_temp::tempdir().expect("resolver tempdir");
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).expect("create home");
        let name = format!("{DEFAULT_BINARY_NAME}{}", std::env::consts::EXE_SUFFIX);

        let artifact_dir = dir.path().join("checkout").join("target").join("debug");
        write_stub_executable(&artifact_dir.join(&name));
        let installed_dir = dir.path().join("opt").join("bin");
        write_stub_executable(&installed_dir.join(&name));

        // Order matters: a relative entry first (a shell would search it, this
        // resolver must not trust it), then the artifact dir, then the durable
        // one. Only the last is an acceptable answer.
        let path_value = std::env::join_paths([
            PathBuf::from("relative-bin"),
            artifact_dir.clone(),
            installed_dir.clone(),
        ])
        .expect("join synthetic PATH");

        let resolved = durable_binary_path_with(
            Ok(artifact_dir.join(&name)),
            &home,
            Some(path_value.as_os_str()),
        );

        assert_eq!(
            assert_durable(&resolved),
            installed_dir.join(&name).to_str().expect("path is UTF-8"),
            "the PATH fallback must skip relative and build-artifact entries"
        );
    }

    /// Issue #1372: a Homebrew deck on Linux runs as its `Cellar` keg — the
    /// kernel resolves `<prefix>/bin/dot-agent-deck` for `/proc/self/exe` — so
    /// step 1 does not recognise it, and step 2a used to pin whatever sat at
    /// `~/.local/bin`: on a remote with both installs, the stale copy that
    /// `remote upgrade` itself used to leave there. The install that IS the
    /// running binary must win, under its stable `<prefix>/bin` name.
    #[cfg(unix)]
    #[test]
    fn durable_binary_path_prefers_the_path_install_that_is_the_running_binary() {
        let dir = crate::test_temp::tempdir().expect("resolver tempdir");
        let home = dir.path().join("home");
        let name = format!("{DEFAULT_BINARY_NAME}{}", std::env::consts::EXE_SUFFIX);

        let keg = dir
            .path()
            .join("linuxbrew/Cellar/dot-agent-deck/0.43.0/bin")
            .join(&name);
        write_stub_executable(&keg);
        let brew_bin = dir.path().join("linuxbrew/bin");
        std::fs::create_dir_all(&brew_bin).expect("create brew bin");
        std::os::unix::fs::symlink(&keg, brew_bin.join(&name)).expect("link the keg");
        let stale = home.join(".local").join("bin").join(&name);
        write_stub_executable(&stale);

        let path_value =
            std::env::join_paths([brew_bin.clone(), PathBuf::from("/usr/bin")]).expect("PATH");
        let resolved =
            durable_binary_path_with(Ok(keg.clone()), &home, Some(path_value.as_os_str()));

        assert_eq!(
            assert_durable(&resolved),
            brew_bin.join(&name).to_str().expect("path is UTF-8"),
            "the running binary's own install must outrank a different ~/.local/bin copy"
        );

        // Control: when the `~/.local/bin` entry IS the running binary (a link
        // to it), it is still the answer — the unchanged step-2a behaviour.
        std::fs::remove_file(&stale).expect("remove the stale copy");
        std::os::unix::fs::symlink(&keg, &stale).expect("link ~/.local/bin to the keg");
        let resolved = durable_binary_path_with(Ok(keg), &home, Some(path_value.as_os_str()));
        assert_eq!(
            assert_durable(&resolved),
            stale.to_str().expect("path is UTF-8"),
        );
    }

    /// Step 2c: a build artifact with neither a `~/.local/bin` candidate nor a
    /// `$PATH` hit is a REFUSAL — and the message has to be actionable, naming
    /// the rejected path and what to do about it.
    #[test]
    fn durable_binary_path_refuses_when_no_durable_candidate_exists() {
        let dir = crate::test_temp::tempdir().expect("resolver tempdir");
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).expect("create home");
        let artifact = dir
            .path()
            .join("checkout")
            .join("target")
            .join("debug")
            .join(DEFAULT_BINARY_NAME);
        write_stub_executable(&artifact);
        let empty = dir.path().join("empty-bin");
        std::fs::create_dir_all(&empty).expect("create empty PATH dir");
        let path_value = std::env::join_paths([empty]).expect("join synthetic PATH");

        let err =
            durable_binary_path_with(Ok(artifact.clone()), &home, Some(path_value.as_os_str()))
                .expect_err("a build artifact with no durable candidate must refuse");

        assert!(
            err.contains(artifact.to_str().expect("artifact path is UTF-8")),
            "the refusal must name the rejected current_exe() path: {err}"
        );
        assert!(
            err.contains("cargo install --path ."),
            "the refusal must say what to do about it: {err}"
        );
        assert!(
            err.contains(".local"),
            "the refusal must name the durable location it looked in: {err}"
        );
    }

    /// Issue #536: a `current_exe()` that fails is a refusal too, and
    /// specifically NOT a fall back to `DEFAULT_BINARY_NAME`. `binary_name()`
    /// legitimately returns that literal in the same situation — writing it
    /// into a file Claude Code hands to `/bin/sh` is what re-opens the very
    /// `$PATH` miss this PRD exists to close.
    #[test]
    fn durable_binary_path_refuses_rather_than_naming_the_bare_binary() {
        let dir = crate::test_temp::tempdir().expect("resolver tempdir");
        // Seeded deliberately: even with a perfectly good durable candidate
        // available, an unknown `current_exe()` must not silently install
        // hooks — and even if it did, it must never be the bare name.
        let installed = dir.path().join(".local").join("bin").join(format!(
            "{DEFAULT_BINARY_NAME}{}",
            std::env::consts::EXE_SUFFIX
        ));
        write_stub_executable(&installed);

        let resolved = durable_binary_path_with(
            Err(std::io::Error::other("no such process")),
            dir.path(),
            None,
        );

        let err = resolved.expect_err("an unresolvable current_exe() must refuse");
        assert!(
            !err.is_empty() && err != DEFAULT_BINARY_NAME,
            "issue #536: the bare crate name is never an acceptable answer here"
        );
        assert!(
            err.contains("cargo install --path ."),
            "the refusal must stay actionable: {err}"
        );
    }

    /// The build-artifact test is on path COMPONENTS, not a substring — so a
    /// home directory literally named `target`, a deck kept under
    /// `/opt/target/release-notes/`, and a `debug` directory whose parent is
    /// not `target` are all accepted, while a real `target/debug` or
    /// `target/release` is caught. A substring check would fail every
    /// near-miss here.
    #[test]
    fn is_build_artifact_path_matches_components_not_substrings() {
        for artifact in [
            "/home/u/code/deck/target/debug/dot-agent-deck",
            "/home/u/code/deck/target/release/dot-agent-deck",
            "/home/u/code/deck/target/debug/deps/dot-agent-deck",
            "target/debug/dot-agent-deck",
        ] {
            assert!(
                is_build_artifact_path(Path::new(artifact)),
                "{artifact} is a cargo build artifact"
            );
        }
        for durable in [
            "/home/target/.local/bin/dot-agent-deck",
            "/opt/target/release-notes/dot-agent-deck",
            "/opt/target/debugger/dot-agent-deck",
            "/srv/build/debug/dot-agent-deck",
            "/srv/release/dot-agent-deck",
            "/usr/local/bin/dot-agent-deck",
            "/home/u/targets/debug/dot-agent-deck",
        ] {
            assert!(
                !is_build_artifact_path(Path::new(durable)),
                "{durable} is not a cargo build artifact — a substring check would \
                 misclassify it"
            );
        }
    }

    #[test]
    fn base_name_reads_a_path_by_its_own_platforms_rules() {
        for (path, name) in [
            ("/home/me/app", Some("app")),
            ("/home/me/app/", Some("app")),
            (r"/home/me/a\b", Some(r"a\b")),
            ("/", None),
            (r"C:\Users\me\app", Some("app")),
            (r"C:\Users\me\app\", Some("app")),
            ("C:/Users/me/app", Some("app")),
            (r"\\?\C:\Users\me\app", Some("app")),
            (r"\\?\UNC\server\share\app", Some("app")),
            (r"\\server\share\app", Some("app")),
            (r"C:\", None),
            (r"\\?\C:\", None),
            (r"\\server\share", None),
        ] {
            assert_eq!(base_name(path), name, "{path}");
        }
    }

    /// PRD #2829: the drives offered at the root of one are the others, in any
    /// spelling of that root, and all of them at the root of a share.
    #[test]
    fn the_other_drives_leave_out_the_one_the_list_is_of() {
        let present = 0b1000_0000_0000_0000_0000_1101; // A:, C:, D: and X:
        for root in [r"C:\", r"c:\", r"\\?\C:\"] {
            assert_eq!(
                drives_besides(present, root),
                [r"A:\", r"D:\", r"X:\"],
                "{root}"
            );
        }
        for share in [r"\\server\files\", r"\\?\UNC\server\files\"] {
            assert_eq!(drives_besides(present, share).len(), 4, "{share}");
        }
    }

    #[test]
    fn without_verbatim_prefix_gives_drives_and_shares_their_usual_spelling() {
        for (path, expected) in [
            (r"\\?\C:\Users\u\deck.exe", r"C:\Users\u\deck.exe"),
            (r"\\?\UNC\server\share\deck.exe", r"\\server\share\deck.exe"),
            (r"\\?\Volume{1-2}\deck.exe", r"\\?\Volume{1-2}\deck.exe"),
            (r"C:\deck.exe", r"C:\deck.exe"),
            ("/usr/bin/deck", "/usr/bin/deck"),
        ] {
            assert_eq!(without_verbatim_prefix(path), expected);
        }
    }

    /// PRD #2828: a message names a folder as the user knows it: no `\\?\\`
    /// prefix and no doubled backslash, and still nothing a terminal obeys.
    #[test]
    fn messages_show_plain_windows_paths() {
        assert_eq!(shown(r"\\?\C:\Users\u\proj"), r"C:\Users\u\proj");
        assert_eq!(shown("a\u{1b}[31mb"), "a\\u{1b}[31mb");
        let gone = crate::agent_pty::AgentPtyError::CwdNotADirectory(r"\\?\C:\gone".into());
        assert_eq!(
            gone.to_string(),
            r#"working directory "C:\gone" is not a directory"#
        );
        assert_eq!(
            crate::project_trust::approve_command_for(
                std::path::Path::new(r"\\?\C:\a b"),
                "team",
                true
            )
            .unwrap(),
            r#"dot-agent-deck trust approve "C:\a b" --orchestration team"#
        );
    }

    /// PRD #2828: a word of a command printed for a person on Windows is one
    /// `cmd.exe` and PowerShell both read as that word; one PowerShell would
    /// expand is written for PowerShell alone; and off Windows nothing moved.
    /// `tests/windows_pasted_commands.rs` has both shells read the words.
    #[test]
    fn a_pasted_word_is_quoted_for_both_windows_shells() {
        for (word, expected) in [
            (r"C:\Users\u\proj", r"C:\Users\u\proj"),
            (r"C:\Users\RUNNER~1\proj", r"C:\Users\RUNNER~1\proj"),
            (r"\\server\share\proj", r"\\server\share\proj"),
            ("u@h", "u@h"),
            (r"C:\a b", r#""C:\a b""#),
            (r"C:\a b\", r#""C:\a b\\""#),
            (r"C:\o'brien & co", r#""C:\o'brien & co""#),
            ("my team", r#""my team""#),
            ("a,b", r#""a,b""#),
            ("@team", r#""@team""#),
            ("~team", r#""~team""#),
            ("100%", r#""100%""#),
            ("", r#""""#),
            // The user's own path, for PowerShell alone.
            (r"C:\$keys\id", r"'C:\$keys\id'"),
            (r"C:\o'brien\`x", r"'C:\o''brien\`x'"),
            ("C:\\a\u{2019}b\\$x", "'C:\\a\u{2019}\u{2019}b\\$x'"),
        ] {
            assert_eq!(pasted_command_word(word, true), expected, "{word}");
            assert_eq!(
                pasted_command_word(word, false),
                shell_quote_if_needed(word),
                "{word}"
            );
        }
    }

    /// PRD #2828: text from a project is in a pasted Windows command only when
    /// neither shell can take part of it for something else; off Windows it is
    /// quoted as before.
    #[test]
    fn a_pasted_untrusted_word_is_one_both_shells_take_whole() {
        for word in [
            "$ & calc & ",
            "%CMDCMDLINE:~0,1% & calc & ",
            "my team\" --yes",
            "$(calc)",
            "a`b",
            "a\u{201C}; calc",
            "a\u{201D}; calc",
            "a\u{201E}; calc",
            "x!CMDCMDLINE:~0,1! --yes",
            "a\ncalc",
            "a\rcalc",
            "a\u{2028}calc",
            "a\u{85}calc",
            "a\tb",
            "a\u{1b}[31m",
            "a\u{202e}b",
        ] {
            assert_eq!(pasted_untrusted_word(word, true), None, "{word:?}");
            assert!(pasted_untrusted_folder(word, true).is_err(), "{word:?}");
            assert_eq!(
                pasted_untrusted_word(word, false),
                Some(shell_quote_if_needed(word)),
                "{word:?}"
            );
        }
        for word in [
            "team",
            "a & calc",
            "a | b > c ^ (d)",
            "it's",
            "it\u{2019}s \u{2018}so\u{2019}",
            "'; calc; '",
            "@team; #x",
            "C:\\caf\u{e9} et th\u{e9}",
        ] {
            assert_eq!(
                pasted_untrusted_word(word, true),
                Some(pasted_command_word(word, true)),
                "{word:?}"
            );
        }
    }

    /// PRD #2828: for a folder no pasted command can hold, the person is told
    /// which folders to rename, all of them at once, and for which characters,
    /// never to go into one. A share cannot be renamed, so there it is another
    /// path to the project.
    #[test]
    fn a_folder_no_command_can_hold_is_one_to_rename() {
        for (path, expected) in [
            (
                r"\\?\C:\$x & calc",
                r"rename the folder C:\$x & calc, whose name has a character a Windows terminal could misread ($), trying again if Windows says a folder is in use",
            ),
            (
                r"C:\work\100% $a $b\sub",
                r"rename the folder C:\work\100% $a $b, whose name has characters a Windows terminal could misread (% and $), trying again if Windows says a folder is in use",
            ),
            (
                "C:\\a\u{202e}b`\u{201c}",
                "rename the folder C:\\a\u{202e}b`\u{201c}, whose name has characters a Windows \
                 terminal could misread (the invisible \\u{202e}, ` and \u{201c}), trying again if \
                 Windows says a folder is in use",
            ),
            (
                r"\\?\UNC\wsl$\Ubuntu\home\me\proj",
                r"open the project by another path than \\wsl$, whose name has a character a Windows terminal could misread ($)",
            ),
            (
                r"\\server\c$\proj",
                r"open the project by another path than \\server\c$, whose name has a character a Windows terminal could misread ($)",
            ),
            (
                r"\\server\share\$a",
                r"rename the folder \\server\share\$a, whose name has a character a Windows terminal could misread ($), trying again if Windows says a folder is in use",
            ),
            (
                r"C:\$a\b\100%\$c\d",
                r"rename the folders C:\$a\b\100%\$c, C:\$a\b\100% and C:\$a, whose names have characters a Windows terminal could misread ($ and %), trying again if Windows says a folder is in use",
            ),
            (
                r"\\server\c$\100%\proj",
                r"rename the folder \\server\c$\100% and open the project by another path than \\server\c$, whose names have characters a Windows terminal could misread ($ and %), trying again if Windows says a folder is in use",
            ),
        ] {
            assert_eq!(
                pasted_untrusted_folder(path, true).unwrap_err(),
                expected,
                "{path:?}"
            );
            assert!(pasted_untrusted_folder(path, false).is_ok(), "{path:?}");
        }
        assert_eq!(
            pasted_untrusted_folder(r"\\?\C:\a b", true).as_deref(),
            Ok(r#""C:\a b""#)
        );
    }

    #[test]
    fn a_pasted_program_keeps_its_drive_outside_the_quotes() {
        for (path, expected) in [
            (r"C:\u\deck.exe", Some(r"C:\u\deck.exe")),
            (
                r"C:\Program Files\deck.exe",
                Some(r#"C:\"Program Files\deck.exe""#),
            ),
            (r"\\srv\a b\deck.exe", Some(r#"\\"srv\a b\deck.exe""#)),
            (r"C:\$x\deck.exe", None),
            ("deck.exe", None),
        ] {
            assert_eq!(pasted_windows_program(path).as_deref(), expected, "{path}");
        }
    }

    /// Scenario: a pin outside every build tree that is a symlink is kept only
    /// when what it resolves to is a real install. A link to a regular install
    /// is kept; a link into `target/debug` and a link into a custom cargo
    /// target dir (`.fingerprint/` beside `deps/`) are not, though neither
    /// link's own spelling names a build tree (PRD #1487 review, Qodo
    /// 4208317449).
    #[cfg(unix)]
    #[test]
    fn is_live_durable_install_resolves_symlinks_before_the_build_output_check() {
        let dir = crate::test_temp::tempdir().expect("tempdir");
        let root = dir.path();
        let links = root.join("usr-local-bin");
        std::fs::create_dir_all(&links).expect("create link dir");
        let link_to = |name: &str, target: &Path| {
            let link = links.join(name);
            std::os::unix::fs::symlink(target, &link).expect("symlink");
            assert!(
                !is_build_artifact_path(&link),
                "the link's own spelling must not already read as build output"
            );
            link
        };

        let install = root.join("opt/deck/bin/dot-agent-deck");
        write_stub_executable(&install);
        assert!(is_live_durable_install(&install));
        let to_install = link_to("to-install", &install);
        assert!(
            is_live_durable_install(&to_install),
            "a symlink to a real install stays kept"
        );

        let debug = root.join("code/deck/target/debug/dot-agent-deck");
        write_stub_executable(&debug);
        let to_debug = link_to("to-debug", &debug);
        assert!(
            !is_live_durable_install(&to_debug),
            "a symlink into target/debug is cargo build output once resolved"
        );

        let profile = root.join("custom-target/dev-profile");
        std::fs::create_dir_all(profile.join(".fingerprint")).expect("create .fingerprint");
        std::fs::create_dir_all(profile.join("deps")).expect("create deps");
        let custom = profile.join("dot-agent-deck");
        write_stub_executable(&custom);
        let to_custom = link_to("to-custom", &custom);
        assert!(
            !is_live_durable_install(&to_custom),
            "a symlink into a custom cargo target dir is cargo build output once resolved"
        );
        let test_binary = profile.join("deps").join("dot_agent_deck-0123abcd");
        write_stub_executable(&test_binary);
        let to_deps = link_to("to-deps", &test_binary);
        assert!(
            !is_live_durable_install(&to_deps),
            "a symlink into a cargo deps/ dir is cargo build output once resolved"
        );
    }

    /// Cargo 1.100 makes neither `.fingerprint/` nor `deps/` in a profile
    /// directory. A build in a custom target dir is still recognised, by the
    /// `.cargo-lock` cargo keeps there, and so is a harness under `build/`.
    #[test]
    fn is_build_artifact_path_reads_the_cargo_1_100_layout_in_a_custom_target_dir() {
        let dir = crate::test_temp::tempdir().expect("tempdir");
        let profile = dir.path().join("custom-target/dev-profile");
        let out = profile.join("build/dot-agent-deck/0123456789abcdef/out");
        std::fs::create_dir_all(&out).expect("create build unit");
        let deck = profile.join("dot-agent-deck");
        let harness = out.join("dot_agent_deck-0123456789abcdef");
        assert!(!is_build_artifact_path(&deck), "nothing of cargo's yet");
        std::fs::write(profile.join(".cargo-lock"), b"").expect("seed .cargo-lock");
        assert!(is_build_artifact_path(&deck));
        assert!(is_build_artifact_path(&harness));
    }

    /// A harness is recognised in the layout cargo used before 1.100 and in the
    /// one it uses since, and nothing is that only resembles either.
    #[test]
    fn is_cargo_test_harness_reads_both_cargo_layouts() {
        let profile = Path::new("/t/debug");
        for harness in [
            "deps/dot_agent_deck-0123456789abcdef",
            "build/dot-agent-deck/0123456789abcdef/out/dot_agent_deck-0123456789abcdef",
        ] {
            let exe = profile.join(harness);
            assert!(is_cargo_test_harness(&exe), "{harness}");
            assert_eq!(
                exe.parent().and_then(cargo_harness_profile_dir),
                Some(profile)
            );
        }
        for other in [
            "dot-agent-deck",
            "deps/dot-agent-deck-linux-amd64",
            // The deck itself, as cargo leaves it in its own build unit.
            "build/dot-agent-deck/0123456789abcdef/out/dot_agent_deck",
            "build/dot-agent-deck/release/out/dot_agent_deck-0123456789abcdef",
            "pkg/dot-agent-deck/0123456789abcdef/out/dot_agent_deck-0123456789abcdef",
            "out/dot_agent_deck-0123456789abcdef",
        ] {
            assert!(!is_cargo_test_harness(&profile.join(other)), "{other}");
        }
    }

    /// Scenario: when a pin's target cannot be resolved, the resolved half of
    /// the keep check refuses it, so the automatic install replaces the entry
    /// rather than deferring to something it could not inspect.
    #[test]
    fn is_live_durable_install_does_not_keep_a_pin_whose_target_cannot_be_resolved() {
        assert!(!resolved_install_is_not_build_output(Err(
            std::io::Error::from(std::io::ErrorKind::PermissionDenied)
        )));
        let durable = std::env::temp_dir()
            .join("no-such-install-dir")
            .join("dot-agent-deck");
        assert!(resolved_install_is_not_build_output(Ok(durable)));
        assert!(!resolved_install_is_not_build_output(Ok(PathBuf::from(
            "/home/u/code/deck/target/release/dot-agent-deck"
        ))));
    }

    /// A near-miss end to end: a deck genuinely installed under a directory
    /// named `target` is returned by step 1, not refused.
    ///
    /// "Genuinely installed" is carried by the synthetic `$PATH` since issue
    /// #1140 — before it, this fixture proved only that the artifact check did
    /// not misfire, and that is still what it is here for. The `$PATH` entry is
    /// what keeps it a test about `is_build_artifact_path` rather than one that
    /// now fails for an unrelated reason.
    #[test]
    fn durable_binary_path_accepts_an_install_under_a_directory_named_target() {
        let dir = crate::test_temp::tempdir().expect("resolver tempdir");
        let install_dir = dir.path().join("target").join("release-notes");
        let installed = install_dir.join(DEFAULT_BINARY_NAME);
        write_stub_executable(&installed);
        let path_value = std::env::join_paths([install_dir]).expect("join synthetic PATH");

        let resolved = durable_binary_path_with(
            Ok(installed.clone()),
            dir.path(),
            Some(path_value.as_os_str()),
        );

        assert_eq!(
            assert_durable(&resolved),
            installed.to_str().expect("installed path is UTF-8")
        );
    }

    /// [`is_installed_location`]'s own truth table, at the level where the
    /// spelling questions live: a trailing separator and a `.` component are
    /// two spellings of one directory and must both match, while a relative
    /// entry (which a shell resolves against ITS own cwd — see
    /// [`is_untrustworthy_path_entry`]) and a `target/{debug,release}` entry
    /// (routine on a developer's `$PATH`, and the one shape this whole resolver
    /// refuses) must not.
    ///
    /// **Every absolute path here is built from a tempdir rather than written
    /// as a `/opt/…` literal, and that is the fixture carrying the test rather
    /// than a style choice.** A POSIX-looking literal is NOT absolute on
    /// Windows — it carries no drive prefix — so [`is_untrustworthy_path_entry`]
    /// classified all three "must match" spellings as relative entries, and the
    /// first version of this test failed on `build-windows` while passing here.
    /// Nothing is created on disk: this predicate compares paths and never
    /// stats one.
    #[test]
    fn is_installed_location_matches_path_entry_spellings_and_skips_untrustworthy_ones() {
        let dir = crate::test_temp::tempdir().expect("resolver tempdir");
        let sep = std::path::MAIN_SEPARATOR;
        let root = dir.path().to_str().expect("tempdir path is UTF-8");

        let home = dir.path().join("home");
        let install_dir = format!("{root}{sep}deck{sep}bin");
        let exe = Path::new(&install_dir).join(DEFAULT_BINARY_NAME);

        for spelling in [
            install_dir.clone(),
            format!("{install_dir}{sep}"),
            format!("{root}{sep}deck{sep}.{sep}bin"),
        ] {
            let value = std::env::join_paths([&spelling]).expect("join synthetic PATH");
            assert!(
                is_installed_location(&exe, &home, Some(value.as_os_str())),
                "`{spelling}` names the directory {} is in",
                exe.display()
            );
        }

        for skipped in [format!("deck{sep}bin"), String::new()] {
            let value = std::env::join_paths([&skipped]).expect("join synthetic PATH");
            assert!(
                !is_installed_location(&exe, &home, Some(value.as_os_str())),
                "a relative or empty $PATH entry (`{skipped}`) is resolved against the \
                 consuming shell's own cwd and cannot vouch for a location"
            );
        }

        let artifact_dir = format!("{root}{sep}w{sep}target{sep}release");
        let artifact_exe = Path::new(&artifact_dir).join(DEFAULT_BINARY_NAME);
        let value = std::env::join_paths([&artifact_dir]).expect("join synthetic PATH");
        assert!(
            !is_installed_location(&artifact_exe, &home, Some(value.as_os_str())),
            "a build-artifact directory on $PATH does not make the artifact installed"
        );

        assert!(
            is_installed_location(
                &home.join(".local").join("bin").join(DEFAULT_BINARY_NAME),
                &home,
                None
            ),
            "the canonical install target counts with no $PATH at all"
        );
        assert!(
            !is_installed_location(&exe, &home, None),
            "and nothing else does"
        );
    }

    /// A `current_exe()` that resolves but is no longer on disk (an upgrade
    /// replaced it, or Linux reported `…/dot-agent-deck (deleted)`) is not
    /// written either: the contract is a path that exists, so the resolver
    /// falls through to the durable candidate.
    #[test]
    fn durable_binary_path_skips_a_current_exe_that_is_no_longer_on_disk() {
        let dir = crate::test_temp::tempdir().expect("resolver tempdir");
        let installed = dir.path().join(".local").join("bin").join(format!(
            "{DEFAULT_BINARY_NAME}{}",
            std::env::consts::EXE_SUFFIX
        ));
        write_stub_executable(&installed);
        let gone = dir.path().join("gone").join(DEFAULT_BINARY_NAME);

        let resolved = durable_binary_path_with(Ok(gone), dir.path(), None);

        assert_eq!(
            assert_durable(&resolved),
            installed.to_str().expect("installed path is UTF-8")
        );
    }

    /// PRD #381 audit, LOW-2. A candidate with mode `0o011` has an exec bit
    /// set, so the old `mode & 0o111 != 0` gate accepted it — but the file is
    /// owned by this test's own user, and for the OWNER the kernel consults the
    /// owner triad alone, which here has no `x`. `access(X_OK)` says so; the
    /// mode bitmask does not. The resolver must therefore step over it and keep
    /// walking, instead of stopping there and persisting a command that fails
    /// with permission denied on every hook, indefinitely.
    ///
    /// (`0o011` rather than the audit's cross-user `0o100`: same class of
    /// defect, same fix, and reproducible without a second uid.)
    #[cfg(unix)]
    #[test]
    fn durable_binary_path_skips_a_candidate_this_user_cannot_execute() {
        use std::os::unix::fs::PermissionsExt;

        let dir = crate::test_temp::tempdir().expect("resolver tempdir");
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).expect("create home");
        let name = format!("{DEFAULT_BINARY_NAME}{}", std::env::consts::EXE_SUFFIX);

        let artifact_dir = dir.path().join("checkout").join("target").join("debug");
        write_stub_executable(&artifact_dir.join(&name));

        // Step 2a: an exec bit is set, but not one that applies to us.
        let unusable = home.join(".local").join("bin").join(&name);
        write_stub_executable(&unusable);
        std::fs::set_permissions(&unusable, std::fs::Permissions::from_mode(0o011))
            .expect("chmod the unusable candidate");
        assert_ne!(
            std::fs::metadata(&unusable)
                .expect("stat the unusable candidate")
                .permissions()
                .mode()
                & 0o111,
            0,
            "the fixture must still satisfy the OLD `mode & 0o111` check, or it \
             proves nothing"
        );

        // Step 2b: a candidate that really is executable by us.
        let usable_dir = dir.path().join("opt").join("bin");
        write_stub_executable(&usable_dir.join(&name));
        let path_value = std::env::join_paths([usable_dir.clone()]).expect("join synthetic PATH");

        let resolved = durable_binary_path_with(
            Ok(artifact_dir.join(&name)),
            &home,
            Some(path_value.as_os_str()),
        );

        assert_eq!(
            assert_durable(&resolved),
            usable_dir.join(&name).to_str().expect("path is UTF-8"),
            "a candidate this user cannot execute must be skipped, not persisted"
        );
    }

    /// The same rule on step 2b: a world-writable `$PATH` candidate is skipped
    /// and the walk continues to a later owner-only one, rather than the first
    /// executable hit winning.
    #[cfg(unix)]
    #[test]
    fn durable_binary_path_skips_a_world_writable_path_candidate() {
        use std::os::unix::fs::PermissionsExt;

        let dir = crate::test_temp::tempdir().expect("resolver tempdir");
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).expect("create home");
        let name = format!("{DEFAULT_BINARY_NAME}{}", std::env::consts::EXE_SUFFIX);

        let artifact_dir = dir.path().join("checkout").join("target").join("debug");
        write_stub_executable(&artifact_dir.join(&name));

        let shared_dir = dir.path().join("srv").join("shared-bin");
        let planted = shared_dir.join(&name);
        write_stub_executable(&planted);
        std::fs::set_permissions(&planted, std::fs::Permissions::from_mode(0o777))
            .expect("chmod the world-writable candidate");

        let tight_dir = dir.path().join("usr").join("bin");
        write_stub_executable(&tight_dir.join(&name));

        let path_value = std::env::join_paths([shared_dir.clone(), tight_dir.clone()])
            .expect("join synthetic PATH");

        let resolved = durable_binary_path_with(
            Ok(artifact_dir.join(&name)),
            &home,
            Some(path_value.as_os_str()),
        );

        assert_eq!(
            assert_durable(&resolved),
            tight_dir.join(&name).to_str().expect("path is UTF-8"),
            "a world-writable $PATH candidate must be skipped, not pinned"
        );
    }

    /// A symlink candidate is judged THROUGH, and written AS, the link: issue
    /// #732 validates the target's owner and directories, but the spelling
    /// written stays the stable `~/.local/bin` name, which is step 2a's whole
    /// point. A target inside a cargo build tree is not refused for being one —
    /// durability is the name's, trust is the target's. The trust half's own
    /// cases are in `paths_trust_tests.rs`.
    #[cfg(unix)]
    #[test]
    fn durable_binary_path_still_accepts_a_symlinked_installed_candidate() {
        let dir = crate::test_temp::tempdir().expect("resolver tempdir");
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).expect("create home");
        let name = format!("{DEFAULT_BINARY_NAME}{}", std::env::consts::EXE_SUFFIX);

        let artifact_dir = dir.path().join("checkout").join("target").join("debug");
        let artifact = artifact_dir.join(&name);
        write_stub_executable(&artifact);

        let link = home.join(".local").join("bin").join(&name);
        std::fs::create_dir_all(link.parent().expect("link has a parent"))
            .expect("create ~/.local/bin");
        std::os::unix::fs::symlink(&artifact, &link).expect("symlink the durable name");

        let resolved = durable_binary_path_with(Ok(artifact.clone()), &home, None);

        assert_eq!(
            assert_durable(&resolved),
            link.to_str().expect("link path is UTF-8"),
            "the symlink spelling is the durable answer and must survive the \
             trust check on its target"
        );
    }

    /// PRD #381 audit, MEDIUM-1, at the unit level: [`pin_is_repairable`] is
    /// the read side of this resolver, and the whole point of it is that a BARE
    /// pin is repairable no matter what the process cwd happens to contain.
    /// `Path::try_exists("dot-agent-deck")` is cwd-relative; the agent's
    /// `/bin/sh` resolves the same string through `$PATH`. The two are not the
    /// same question, and only the second one is the one that runs.
    #[test]
    fn pin_is_repairable_rejects_a_bare_or_relative_pin() {
        assert!(
            pin_is_repairable(DEFAULT_BINARY_NAME),
            "a bare command name is issue #536's own shape and is always repairable"
        );
        assert!(
            pin_is_repairable("./dot-agent-deck"),
            "a cwd-relative pin is resolved by the agent, not by us"
        );
        assert!(
            pin_is_repairable("target/debug/dot-agent-deck"),
            "a relative build-artifact pin is repairable twice over"
        );
    }

    /// The other half of the same predicate, and the reason it is not simply
    /// "is this absolute": an absolute pin still has to be a regular file this
    /// user can execute, and still must not be a build artifact.
    #[test]
    fn pin_is_repairable_judges_an_absolute_pin_on_the_resolver_invariant() {
        let dir = crate::test_temp::tempdir().expect("pin tempdir");

        let live = dir.path().join("opt").join(DEFAULT_BINARY_NAME);
        write_stub_executable(&live);
        assert!(
            !pin_is_repairable(live.to_str().expect("UTF-8")),
            "a usable absolute pin is preserved — repairing what merely differs \
             is what PRD #381 Open Question 3 rules out"
        );

        let gone = dir.path().join("pruned").join(DEFAULT_BINARY_NAME);
        assert!(
            pin_is_repairable(gone.to_str().expect("UTF-8")),
            "a positively-missing pin is the original repair trigger"
        );

        let artifact = dir
            .path()
            .join("checkout")
            .join("target")
            .join("release")
            .join(DEFAULT_BINARY_NAME);
        write_stub_executable(&artifact);
        assert!(
            pin_is_repairable(artifact.to_str().expect("UTF-8")),
            "a LIVE build artifact is repairable: it is exactly what this PRD \
             refuses to write, and it disappears with its worktree"
        );

        let a_directory = dir.path().join("opt");
        assert!(
            pin_is_repairable(a_directory.to_str().expect("UTF-8")),
            "a directory exists but is not an executable file"
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let not_executable = dir.path().join("data").join(DEFAULT_BINARY_NAME);
            write_stub_executable(&not_executable);
            std::fs::set_permissions(&not_executable, std::fs::Permissions::from_mode(0o644))
                .expect("chmod");
            assert!(
                pin_is_repairable(not_executable.to_str().expect("UTF-8")),
                "a non-executable file cannot be a hook command"
            );
        }
    }

    /// Issue #1136, the first half: on Windows [`join_home_and_rest`] glues with
    /// the native separator and rewrites the remainder's forward slashes; on
    /// Unix it is exactly the `format!("{home}/{rest}")` it replaced. Driven
    /// through the parameterised form so both branches are asserted on every
    /// host — there is no other way to see the Windows one from Linux CI.
    #[test]
    fn join_home_and_rest_uses_the_targets_own_separator() {
        // The defect's own shape: a native home welded to a `/` remainder.
        assert_eq!(
            join_home_and_rest_for(r"C:\Users\me", "proj", true),
            r"C:\Users\me\proj"
        );
        assert_eq!(
            join_home_and_rest_for(r"C:\Users\me", "proj/sub", true),
            r"C:\Users\me\proj\sub"
        );
        // An empty remainder (`~/`) leaves a trailing separator, and a rooted
        // remainder (`~//foo`) doubles one — both mirroring the Unix branch
        // rather than quietly diverging from it.
        assert_eq!(
            join_home_and_rest_for(r"C:\Users\me", "", true),
            "C:\\Users\\me\\"
        );
        assert_eq!(
            join_home_and_rest_for(r"C:\Users\me", "/foo", true),
            r"C:\Users\me\\foo"
        );
        assert_eq!(join_home_and_rest_for("/home/me", "", false), "/home/me/");
        assert_eq!(
            join_home_and_rest_for("/home/me", "/foo", false),
            "/home/me//foo"
        );

        // Unix rules rewrite nothing: `\` is a legal character in a Unix file
        // name, so a remainder holding one must survive verbatim.
        assert_eq!(
            join_home_and_rest_for("/home/me", "proj/sub", false),
            "/home/me/proj/sub"
        );
        assert_eq!(
            join_home_and_rest_for("/home/me", r"odd\name", false),
            r"/home/me/odd\name"
        );
    }

    /// The public wrapper dispatches on the host, so its output is the
    /// parameterised form's for this target and nothing else.
    #[test]
    fn join_home_and_rest_dispatches_on_the_host() {
        let home = home_dir();
        let home = home.to_string_lossy();
        assert_eq!(
            join_home_and_rest(&home, "proj/sub"),
            join_home_and_rest_for(&home, "proj/sub", cfg!(windows))
        );
    }

    /// Issue #1136, the other half: `~\proj` is a tilde path on Windows and a
    /// file name on Unix. Parameterised for the same reason as above.
    #[test]
    fn strip_tilde_prefix_accepts_a_backslash_only_under_windows_rules() {
        for windows_rules in [true, false] {
            assert_eq!(
                strip_tilde_prefix_for("~/proj", windows_rules),
                Some("proj")
            );
            assert_eq!(strip_tilde_prefix_for("~/", windows_rules), Some(""));
            // A bare `~` has no remainder; the caller expands it to the home
            // directory itself. `~user` is not a form this expands at all, and
            // a tilde anywhere but the front is just a character.
            assert_eq!(strip_tilde_prefix_for("~", windows_rules), None);
            assert_eq!(strip_tilde_prefix_for("~other/proj", windows_rules), None);
            assert_eq!(strip_tilde_prefix_for("/a/~/b", windows_rules), None);
            assert_eq!(strip_tilde_prefix_for("", windows_rules), None);
        }

        assert_eq!(strip_tilde_prefix_for(r"~\proj", true), Some("proj"));
        assert_eq!(
            strip_tilde_prefix_for(r"~\proj", false),
            None,
            r"on Unix `~\proj` names a directory and must not be expanded"
        );
    }

    /// The public wrapper dispatches on the host.
    #[test]
    fn strip_tilde_prefix_dispatches_on_the_host() {
        assert_eq!(
            strip_tilde_prefix(r"~\proj"),
            strip_tilde_prefix_for(r"~\proj", cfg!(windows))
        );
        assert_eq!(strip_tilde_prefix("~/proj"), Some("proj"));
    }

    /// Issue #1135: the `DOT_AGENT_DECK_LOG=1` default is a location the host
    /// actually has. The Unix value is pinned byte-for-byte because this is a
    /// documented path (`docs/configuration.md`, `docs/troubleshooting.md`);
    /// the Windows value is pinned to the system temp directory, which is what
    /// the docs now name and what `\tmp\dot-agent-deck.log` was not.
    #[test]
    fn default_debug_log_path_is_platform_appropriate() {
        let path = default_debug_log_path();
        assert_eq!(
            path.file_name().and_then(|n| n.to_str()),
            Some("dot-agent-deck.log")
        );
        assert!(
            path.is_absolute(),
            "{} must be absolute for this platform — a relative default would \
             land wherever the process happens to have been started",
            path.display()
        );

        #[cfg(unix)]
        assert_eq!(path, PathBuf::from("/tmp/dot-agent-deck.log"));

        #[cfg(windows)]
        {
            assert_eq!(
                path.parent(),
                Some(std::env::temp_dir().as_path()),
                "the default must sit in the system temp directory"
            );
            // The defect itself: the old literal is rooted but driveless, so it
            // resolved against the current drive as `\tmp\...`.
            assert_ne!(path, PathBuf::from("/tmp/dot-agent-deck.log"));
            assert!(
                !path.to_string_lossy().starts_with(r"\tmp"),
                "{} must not be the driveless `\\tmp` the docs never named",
                path.display()
            );
        }
    }
}
