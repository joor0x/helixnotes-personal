//! End-to-end checks against a real SSH server. Ignored unless `HELIX_SSH_TEST_URI` names a
//! disposable folder, e.g. `ssh://user@127.0.0.1:2222/tmp/helix-vault`:
//!
//! ```text
//! HELIX_SSH_TEST_URI=ssh://… cargo test vfs::integration_tests -- --ignored --nocapture
//! ```
//!
//! `HELIX_SSH_TEST_SSHD_PID`, when set, is the server's listener: its session processes are
//! killed mid-test to prove that operations reconnect on their own.

use super::sftp::{self, ConnectError, ConnectRequest};
use super::{fs, remote_path, VfsPathExt, WalkDir};
use crate::vault::operations;
use std::path::Path;
use std::time::{Duration, Instant};

fn connect(uri: &str) -> std::path::PathBuf {
    let request = |trust_fingerprint| ConnectRequest {
        target: remote_path::parse_ssh_uri(uri).expect("valid test URI"),
        password: std::env::var("HELIX_SSH_TEST_PASSWORD").ok(),
        trust_fingerprint,
    };
    match sftp::connect(request(None)) {
        Ok(root) => root,
        Err(ConnectError::HostKeyUnknown { fingerprint, .. }) => {
            sftp::connect(request(Some(fingerprint))).expect("connects after trusting the host")
        }
        Err(error) => panic!("could not connect: {}", error.message()),
    }
}

#[test]
#[ignore = "needs an SSH server; see the module documentation"]
fn a_vault_on_an_ssh_server_behaves_like_a_local_one() {
    let Ok(uri) = std::env::var("HELIX_SSH_TEST_URI") else {
        panic!("set HELIX_SSH_TEST_URI");
    };
    let root = connect(&uri);
    let vault = root.to_string_lossy().into_owned();
    assert!(super::is_remote(&root));

    // Plain file operations.
    fs::create_dir_all(root.join("Work").join("Deep")).unwrap();
    let file = root.join("Work").join("plain.txt");
    fs::write(&file, b"one").unwrap();
    assert_eq!(fs::read_to_string(&file).unwrap(), "one");
    assert!(file.v_is_file() && root.join("Work").v_is_dir());
    assert_eq!(fs::metadata(&file).unwrap().len(), 3);
    super::write_atomic(&file, b"two!").unwrap();
    assert_eq!(fs::read(&file).unwrap(), b"two!");
    assert_eq!(super::read_head(&file, 2).unwrap(), b"tw");
    let exists = super::write_new(&file, b"x").unwrap_err();
    assert_eq!(exists.kind(), std::io::ErrorKind::AlreadyExists);
    let other = root.join("Work").join("other.txt");
    super::write_new(&other, b"other").unwrap();
    let clash = super::rename_noreplace(&file, &other).unwrap_err();
    assert_eq!(clash.kind(), std::io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read(&other).unwrap(), b"other");
    fs::rename(&file, root.join("Work").join("Deep").join("moved.txt")).unwrap();
    assert!(!file.v_exists());
    assert_eq!(
        fs::metadata(root.join("missing")).unwrap_err().kind(),
        std::io::ErrorKind::NotFound
    );
    let names: Vec<String> = WalkDir::new(root.join("Work"))
        .into_iter()
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    for name in ["Deep", "moved.txt", "other.txt"] {
        assert!(
            names.iter().any(|found| found == name),
            "{name} in {names:?}"
        );
    }
    // A leftover upload would be visible as a hidden sibling.
    let listed: Vec<String> = fs::read_dir(root.join("Work"))
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        listed.iter().all(|name| !name.starts_with(".helixnotes-")),
        "{listed:?}"
    );

    // The vault layer on top of it.
    operations::ensure_vault_structure(&vault).unwrap();
    let notebook = operations::create_notebook(&vault, None, "Projects").unwrap();
    let note = operations::create_note(&vault, Some("Projects"), "Remote plan").unwrap();
    assert!(Path::new(&note.path).starts_with(&notebook.path));
    let content = operations::read_note(&vault, &note.path).unwrap();
    let saved = operations::save_note(
        &vault,
        &note.path,
        &content.meta,
        "Hello from SFTP\n",
        &content.raw,
    )
    .unwrap();
    assert!(saved.is_some());
    let reread = operations::read_note(&vault, &note.path).unwrap();
    assert!(reread.raw.contains("Hello from SFTP"));
    let attachment = operations::save_attachment(&vault, "pixel.png", b"\x89PNG").unwrap();
    let again = operations::save_attachment(&vault, "pixel.png", b"\x89PNG2").unwrap();
    assert_ne!(
        attachment, again,
        "a second attachment never overwrites the first"
    );
    assert_eq!(fs::read(root.join(&attachment)).unwrap(), b"\x89PNG");

    // Search runs on an index held in memory.
    let index = crate::search::SearchIndex::new(&vault).unwrap();
    index.rebuild(&vault).unwrap();
    let page = index.search_top("SFTP", 5).unwrap();
    assert_eq!(page.results.len(), 1, "the saved note is found");

    // Losing the connection is repaired by the next operation.
    if let Ok(pid) = std::env::var("HELIX_SSH_TEST_SSHD_PID") {
        let killed = std::process::Command::new("pkill")
            .args(["-P", &pid])
            .status()
            .unwrap();
        assert!(killed.success(), "a session process was killed");
        std::thread::sleep(Duration::from_millis(300));
        assert!(fs::read_to_string(&note.path)
            .unwrap()
            .contains("Hello from SFTP"));
        fs::write(root.join("after-reconnect.txt"), b"ok").unwrap();
        assert_eq!(fs::read(root.join("after-reconnect.txt")).unwrap(), b"ok");
    }

    // Changes made on the server by someone else reach the watcher.
    let (events, received) = std::sync::mpsc::channel();
    let _watcher = super::watcher::RemoteWatcher::start(&root, events).unwrap();
    std::thread::sleep(Duration::from_secs(2));
    fs::write(root.join("Projects").join("External.md"), b"# External\n").unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut seen = false;
    while !seen && Instant::now() < deadline {
        while let Ok(Ok(event)) = received.try_recv() {
            seen |= event
                .paths
                .iter()
                .any(|path| path == &root.join("Projects").join("External.md"));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    assert!(
        seen,
        "the external change was reported on the app's own path"
    );

    operations::delete_note(&vault, &note.path).unwrap();
    assert!(!Path::new(&note.path).v_exists());
    fs::remove_dir_all(root.join("Work")).unwrap();
    assert!(!root.join("Work").v_exists());
}
