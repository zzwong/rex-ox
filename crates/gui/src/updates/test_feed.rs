use std::{
    cell::RefCell,
    fs,
    io::{BufRead, BufReader, Write},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::{Child, ChildStdout, Command, Stdio},
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
};

use serde_json::json;

use super::install;

#[derive(Clone)]
pub(super) struct Fixture {
    pub(super) program: Arc<[u8]>,
    pub(super) lock_root: PathBuf,
    workers: Option<Arc<Mutex<Vec<JoinHandle<()>>>>>,
}

// Each recorder runs in its own test subprocess with a private home.
thread_local! {
    pub(super) static FIXTURE: RefCell<Option<Fixture>> = const { RefCell::new(None) };
}

pub(super) fn run_on_test_worker<F: FnOnce() + Send + 'static>(work: F) -> Result<(), F> {
    let Some(fixture) = FIXTURE.with(|slot| slot.borrow().clone()) else { return Err(work) };
    let Some(workers) = fixture.workers.clone() else { return Err(work) };
    // The test dispatcher otherwise runs both ends of the publication fence on one thread.
    workers.lock().unwrap().push(thread::spawn(move || {
        FIXTURE.with(|slot| slot.replace(Some(fixture)));
        work();
    }));
    Ok(())
}

pub(crate) struct Recorder {
    child: Child,
    stdout: BufReader<ChildStdout>,
    scratch: tempfile::TempDir,
    workers: Option<Arc<Mutex<Vec<JoinHandle<()>>>>>,
}

impl Recorder {
    pub(crate) fn start() -> Self {
        Self::launch(&[])
    }

    pub(crate) fn available() -> Self {
        Self::launch(&["--available"])
    }

    pub(crate) fn ineligible() -> Self {
        Self::launch(&["--ineligible"])
    }

    fn launch(args: &[&str]) -> Self {
        let scratch = tempfile::tempdir().unwrap();
        let scripts = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts");
        let mut child = Command::new("/usr/bin/python3")
            .args(["-I", "-B"])
            .arg(scripts.join("fixtures/gui_update_feed.py"))
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let workers = args.contains(&"--available").then(Arc::default);
        let mut recorder = Self { child, stdout, scratch, workers };
        let mut status = install::tests::report();
        if args.contains(&"--ineligible") {
            status["reason"] = json!("discovery_not_approved");
            status["capabilities"]["update"] = json!(false);
        }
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
                        workers: recorder.workers.clone(),
                    }))
                    .is_none()
            );
        });
        recorder
    }

    pub(crate) fn publish(&mut self, version: &str) {
        writeln!(self.child.stdin.as_mut().unwrap(), "publish {version}").unwrap();
        self.read_line::<()>();
    }

    pub(crate) fn requests(&mut self) -> Vec<[String; 3]> {
        self.join_workers();
        writeln!(self.child.stdin.as_mut().unwrap(), "requests").unwrap();
        self.read_line()
    }

    pub(crate) fn assert_idle(&mut self, trigger: &str) {
        let requests = self.requests();
        assert!(requests.is_empty(), "{trigger} sent release requests: {requests:?}");
    }

    fn join_workers(&self) {
        if let Some(workers) = &self.workers {
            for worker in std::mem::take(&mut *workers.lock().unwrap()) {
                let result = worker.join();
                if !thread::panicking() {
                    result.unwrap();
                }
            }
        }
    }

    fn read_line<T: serde::de::DeserializeOwned>(&mut self) -> T {
        let mut line = String::new();
        assert_ne!(self.stdout.read_line(&mut line).unwrap(), 0, "update recorder exited early");
        serde_json::from_str(&line).unwrap()
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.join_workers();
        // EOF asks the recorder to shut its loopback listener down.
        drop(self.child.stdin.take());
        let status = self.child.wait();
        FIXTURE.with(|fixture| fixture.take());
        if !std::thread::panicking() {
            assert!(status.unwrap().success(), "update recorder did not shut down cleanly");
        }
    }
}
