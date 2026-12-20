//! What holding a folder prevents on Windows and what it leaves possible, and
//! how long a start holds one.

use std::os::windows::ffi::OsStrExt as _;
use std::process::{Command, Stdio};

use windows_sys::Win32::System::IO::DeviceIoControl;

use super::*;
use crate::platform::exe_lookup::system_program;

const PROJECT: &str = "project";

/// `<scratch>\parent\project` with one file in it.
fn project() -> (tempfile::TempDir, PathBuf) {
    let scratch = crate::test_temp::tempdir().unwrap();
    let project = scratch.path().join("parent").join(PROJECT);
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("file"), "first").unwrap();
    (scratch, project)
}

fn aside(path: &Path) -> PathBuf {
    path.with_extension("aside")
}

/// Make the folder `path` a junction to `target` where it stands, as another
/// program with the right to write to it can.
fn become_junction(path: &Path, target: &Path) -> io::Result<()> {
    const FSCTL_SET_REPARSE_POINT: u32 = 0x0009_00A4;
    const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
    let folder = std::fs::OpenOptions::new()
        .write(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let name: Vec<u16> = std::ffi::OsStr::new(&format!(r"\??\{}\", startable(target).display()))
        .encode_wide()
        .collect();
    let length = name.len() as u16 * 2;
    let mut request = IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes().to_vec();
    // The size of what follows, then offset and length of the two names, of
    // which the second, for display, is empty.
    for number in [8 + length + 4, 0, 0, length, length + 2, 0] {
        request.extend(number.to_le_bytes());
    }
    for unit in name.iter().chain(&[0, 0]) {
        request.extend(unit.to_le_bytes());
    }
    let mut returned = 0;
    // SAFETY: an open handle, an input buffer of the length given, and neither
    // an output buffer nor an overlapped structure.
    let done = unsafe {
        DeviceIoControl(
            folder.as_raw_handle(),
            FSCTL_SET_REPARSE_POINT,
            request.as_ptr().cast(),
            request.len() as u32,
            std::ptr::null_mut(),
            0,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    if done == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[test]
fn a_held_folder_and_its_parents_stay_where_they_are() {
    let (_scratch, project) = project();
    let parent = project.parent().unwrap().to_path_buf();
    let held = HeldDir::open(&project).unwrap();

    std::fs::rename(&project, aside(&project)).expect_err("renamed while held");
    std::fs::rename(&parent, aside(&parent)).expect_err("its parent was renamed while held");
    std::fs::remove_dir_all(&parent).expect_err("deleted while held");

    drop(held);
    std::fs::rename(&project, aside(&project)).expect("free again");
    std::fs::rename(&parent, aside(&parent)).expect("the parent is free again");
}

/// What an agent, `git` and an editor do in a project folder.
#[test]
fn work_goes_on_in_a_held_folder() {
    let (_scratch, project) = project();
    let _held = HeldDir::open(&project).unwrap();

    std::fs::write(project.join("new"), "second").expect("create a file");
    // Saving through a temporary file, over the one that is there.
    std::fs::rename(project.join("new"), project.join("file")).expect("replace a file");
    assert_eq!(
        std::fs::read_to_string(project.join("file")).unwrap(),
        "second"
    );
    std::fs::create_dir(project.join("folder")).expect("create a folder");
    std::fs::rename(project.join("folder"), project.join("renamed")).expect("rename a folder");
    std::fs::remove_dir(project.join("renamed")).expect("remove a folder");
    for args in [
        &["init", "--quiet"][..],
        &["add", "file"],
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "commit",
            "--quiet",
            "-m",
            "x",
        ],
        &["mv", "file", "moved"],
        &["checkout", "--quiet", "--force", "HEAD"],
    ] {
        let output = crate::git_env::git_at(&startable(&project))
            .args(args)
            .output()
            .expect("run git");
        assert!(output.status.success(), "git {args:?}: {output:?}");
    }
    std::fs::remove_file(project.join("file")).expect("remove a file");
}

/// Why [`HeldDir`] shares its folder for writing.
#[test]
fn a_folder_shared_for_reading_only_lets_nobody_save_through_a_temporary_file() {
    let (_scratch, project) = project();
    std::fs::write(project.join("new"), "second").unwrap();
    let _held = std::fs::OpenOptions::new()
        .access_mode(FILE_LIST_DIRECTORY)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(&project)
        .unwrap();
    std::fs::rename(project.join("new"), project.join("file"))
        .expect_err("sharing for reading would do, and would keep the folder safer");
}

/// The gap that leaves, and what closes it.
#[test]
fn only_an_empty_held_folder_can_become_a_junction() {
    let (scratch, project) = project();
    let target = scratch.path().join("elsewhere");
    std::fs::create_dir(&target).unwrap();

    let held = HeldDir::open(&project).unwrap();
    become_junction(&project, &target).expect_err("a folder with something in it");
    assert!(project.join("file").exists());

    std::fs::remove_file(project.join("file")).unwrap();
    become_junction(&project, &target).expect("the premise: an empty one can");
    drop(held);
    assert!(HeldDir::open(&project).is_err(), "a junction is not held");
    let led_to = HeldDir::open_following(&project).unwrap();
    assert_eq!(
        led_to.path(),
        std::fs::canonicalize(&target).unwrap(),
        "the real path"
    );
}

#[test]
fn an_identity_tells_a_folder_from_one_that_took_its_name() {
    let (_scratch, project) = project();
    let identity = |path: &Path| file_identity(HeldDir::open(path).unwrap().file());
    let first = identity(&project);
    assert!(first.is_some());
    assert_eq!(identity(&project), first);
    std::fs::rename(&project, aside(&project)).unwrap();
    std::fs::create_dir(&project).unwrap();
    assert_ne!(identity(&project), first);
    assert_eq!(identity(&aside(&project)), first, "a renamed one keeps it");
}

#[test]
fn both_halves_of_a_file_number_count() {
    let mut id = [0; 16];
    id[..8].copy_from_slice(&7_u64.to_le_bytes());
    assert_eq!(fold_file_id(id), 7);
    id[8] = 1;
    let one = fold_file_id(id);
    id[8] = 2;
    assert_ne!(one, 7);
    assert_ne!(one, fold_file_id(id));
}

/// A process' own handle on its folder is what lets the deck let go.
#[test]
fn a_started_program_keeps_its_folder_where_it_is() {
    let (_scratch, project) = project();
    let held = HeldDir::open(&project).unwrap();
    let mut child = Command::new(system_program("cmd.exe").unwrap())
        .args(["/d", "/c", "pause"])
        .current_dir(startable(held.path()))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    assert!(
        wait_until_entered(child.as_handle(), Duration::from_secs(30)),
        "the program never opened its folder, or Windows keeps it elsewhere now"
    );
    assert!(
        working_folder_handle(child.as_handle()).is_some(),
        "it ended"
    );
    drop(held);
    std::fs::rename(&project, aside(&project)).expect_err("renamed under a running program");
    child.kill().unwrap();
    child.wait().unwrap();
}

/// A folder whose path has `length` characters as a program is started in it.
/// When the deck cannot go on holding the folder, the caller is told, so that
/// it ends the process.
#[test]
fn a_hold_that_cannot_go_on_is_an_error() {
    let (_scratch, project) = project();
    let held = HeldDir::open(&project).unwrap();
    let no_handle = Err(io::Error::from(io::ErrorKind::PermissionDenied));
    let error = hold_in_the_background(no_handle, held).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    std::fs::rename(&project, aside(&project)).expect("no longer held");
}

/// `.dot-agent-deck` in the project is held with it, and a project whose own
/// one cannot be held is refused.
#[test]
fn a_project_whose_coordination_folder_cannot_be_held_is_refused() {
    use crate::project_resolve::VerifiedProjectDir;
    let (_scratch, project) = project();
    let inside = project.join(crate::orchestrator_context::CONTEXT_DIR_NAME);
    VerifiedProjectDir::open(&project).expect("without one there is nothing to hold");

    std::fs::create_dir(&inside).unwrap();
    let verified = VerifiedProjectDir::open(&project).unwrap();
    std::fs::rename(&inside, aside(&inside)).expect_err("renamed while held");
    drop(verified);

    let elsewhere = project.with_file_name("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    become_junction(&inside, &elsewhere).unwrap();
    VerifiedProjectDir::open(&project).expect_err("it leads to another folder");
}

fn folder_of_length(root: &Path, length: usize) -> PathBuf {
    let mut path = startable(root).into_os_string().into_string().unwrap();
    while path.len() < length {
        // A name of at most 100 characters, and no rest too short for one.
        let left = length - path.len() - 1;
        let name = if left > 101 { 100.min(left - 2) } else { left };
        path.push('\\');
        path.extend(std::iter::repeat_n('x', name));
    }
    assert_eq!(path.len(), length);
    // Under its long name, so that the path's length does not matter here.
    std::fs::create_dir_all(format!(r"\\?\{path}")).unwrap();
    path.into()
}

#[test]
fn windows_starts_nothing_in_a_folder_with_a_longer_path() {
    let scratch = crate::test_temp::tempdir().unwrap();
    let root = std::fs::canonicalize(scratch.path()).unwrap();
    let starts = |length: usize| {
        Command::new(system_program("cmd.exe").unwrap())
            .args(["/d", "/c", "exit"])
            .current_dir(folder_of_length(&root, length))
            .status()
            .is_ok_and(|status| status.success())
    };
    let lengths = LONGEST_WORKING_FOLDER - 14..LONGEST_WORKING_FOLDER + 6;
    let works: Vec<usize> = lengths.filter(|length| starts(*length)).collect();
    assert_eq!(works.last(), Some(&LONGEST_WORKING_FOLDER), "{works:?}");
}
