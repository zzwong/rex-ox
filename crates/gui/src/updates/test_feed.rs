use std::{
    cell::RefCell,
    fs,
    io::{BufRead, BufReader, Write},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::{Child, ChildStdout, Command, Stdio},
    sync::Arc,
};

use serde_json::json;

use super::install;

pub(super) struct Fixture {
    pub(super) program: Arc<[u8]>,
    pub(super) lock_root: PathBuf,
}

// The GPUI test dispatcher runs foreground and background tasks on the same
// thread. Each recorder runs in its own test subprocess with a private home.
thread_local! {
    pub(super) static FIXTURE: RefCell<Option<Fixture>> = const { RefCell::new(None) };
}

pub(crate) struct Recorder {
    child: Child,
    stdout: BufReader<ChildStdout>,
    scratch: tempfile::TempDir,
}

impl Recorder {
    pub(crate) fn start() -> Self {
        Self::with_status(install::tests::report())
    }

    pub(crate) fn with_status(mut status: serde_json::Value) -> Self {
        let scratch = tempfile::tempdir().unwrap();
        let scripts = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts");
        let mut child = Command::new("/usr/bin/python3")
            .args(["-I", "-B"])
            .arg(scripts.join("fixtures/gui_update_feed.py"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let mut recorder = Self { child, stdout, scratch };
        let image = fs::metadata("/proc/self/exe").unwrap();
        status["identity"]["running"] = json!({"device": image.dev(), "inode": image.ino()});
        writeln!(recorder.child.stdin.as_mut().unwrap(), "{status}").unwrap();
        let program: String = recorder.read_line();
        FIXTURE.with(|fixture| {
            assert!(
                fixture
                    .replace(Some(Fixture {
                        program: Arc::from(program.into_bytes()),
                        lock_root: recorder.scratch.path().to_owned(),
                    }))
                    .is_none()
            );
        });
        recorder
    }

    pub(crate) fn requests(&mut self) -> Vec<[String; 3]> {
        writeln!(self.child.stdin.as_mut().unwrap(), "requests").unwrap();
        self.read_line()
    }

    pub(crate) fn assert_idle(&mut self, trigger: &str) {
        let requests = self.requests();
        assert!(requests.is_empty(), "{trigger} sent release requests: {requests:?}");
    }

    fn read_line<T: serde::de::DeserializeOwned>(&mut self) -> T {
        let mut line = String::new();
        assert_ne!(self.stdout.read_line(&mut line).unwrap(), 0, "update recorder exited early");
        serde_json::from_str(&line).unwrap()
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        // EOF asks the recorder to shut its loopback listener down.
        drop(self.child.stdin.take());
        let status = self.child.wait();
        FIXTURE.with(|fixture| fixture.take());
        if !std::thread::panicking() {
            assert!(status.unwrap().success(), "update recorder did not shut down cleanly");
        }
    }
}
