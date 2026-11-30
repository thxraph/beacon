//! Test folders removed when their test ends (decision 0066). The unit tests use it as
//! `crate::test_folder`; `tests/common/mod.rs` includes the same file for the integration tests.

use std::cell::RefCell;
use std::path::PathBuf;
use std::time::Duration;

/// Makes `dir` a fresh, empty folder and removes it when the calling test ends. Each test runs
/// on its own thread, whose thread-locals are dropped once the test function has returned or
/// unwound, so after the guards that are its locals: a daemon a guard stops is gone before its
/// home is removed, and cannot write its log into the folder again afterwards.
pub fn fresh(dir: PathBuf) -> PathBuf {
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    FOLDERS.with(|f| f.0.borrow_mut().push(dir.clone()));
    dir
}

thread_local! {
    static FOLDERS: Folders = const { Folders(RefCell::new(Vec::new())) };
}

struct Folders(RefCell<Vec<PathBuf>>);

impl Drop for Folders {
    fn drop(&mut self) {
        for dir in self.0.borrow().iter() {
            // A process that has just exited can hold a file for a moment on Windows. Never
            // panic here: a panic in a thread-local's destructor aborts the test binary.
            for _ in 0..20 {
                match std::fs::remove_dir_all(dir) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                        std::thread::sleep(Duration::from_millis(50))
                    }
                    _ => break,
                }
            }
        }
    }
}
