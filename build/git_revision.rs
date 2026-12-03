// Shared by the binaries' build scripts (`include!`d, since a build script
// cannot depend on a sibling crate without compiling it for the host).
//
// Emits REX_GIT_COMMIT (short hash, empty without source provenance) and
// REX_GIT_DIRTY ("1" or "0") as rustc-env for the binary being built. Doing
// this per binary keeps a moving HEAD from invalidating the library crates.

use std::path::Path;
use std::process::Command;

fn git(root: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git").arg("-C").arg(root).args(args).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn emit_git_revision() {
    let manifest = std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR");
    let root = Path::new(&manifest).join("../..");

    // What the dirty check can notice: an edit to this binary's own crate,
    // to rex-core, to a manifest or to the lock file. Each of those rebuilds
    // this binary anyway, so rerunning here costs nothing extra. The other
    // binary's crate is left out because an edit there would rebuild this
    // one for nothing.
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../../build/git_revision.rs");
    println!("cargo:rerun-if-changed=../../build/archive-revision");
    println!("cargo:rerun-if-changed=../../Cargo.toml");
    println!("cargo:rerun-if-changed=../../Cargo.lock");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=../core/Cargo.toml");
    println!("cargo:rerun-if-changed=../core/src");

    // A source tarball unpacked inside someone else's repository would
    // otherwise report that repository's commit. `.git` is a file in a
    // linked worktree.
    let own_checkout = root.join(".git").exists();
    let commit = if own_checkout {
        git(&root, &["rev-parse", "--short=7", "HEAD"])
    } else {
        std::fs::read_to_string(root.join("build/archive-revision")).ok().and_then(|value| {
            let value = value.trim();
            (value.len() == 40 && value.bytes().all(|b| b.is_ascii_hexdigit())).then(|| value[..7].to_owned())
        })
    };

    if own_checkout && commit.is_some() {
        // The index is left unwatched: `git status` rewrites it, which would
        // rebuild both binaries for a change the next source edit or commit
        // reports anyway.
        // `--git-path` resolves HEAD, the ref it names and packed-refs to the
        // right directory in a linked worktree. A watched path that does not
        // exist would rerun this script on every build, so only existing
        // ones are named.
        let mut watched = vec!["HEAD".to_owned(), "packed-refs".to_owned()];
        if let Some(head_ref) = git(&root, &["symbolic-ref", "-q", "HEAD"]) {
            watched.push(head_ref);
        }
        for name in watched {
            if let Some(path) = git(&root, &["rev-parse", "--git-path", &name]) {
                let path = root.join(path);
                if path.exists() {
                    println!("cargo:rerun-if-changed={}", path.display());
                }
            }
        }
    }

    let dirty = own_checkout && commit.is_some() && git(&root, &["status", "--porcelain"]).is_some_and(|s| !s.is_empty());
    println!("cargo:rustc-env=REX_GIT_COMMIT={}", commit.unwrap_or_default());
    println!("cargo:rustc-env=REX_GIT_DIRTY={}", if dirty { "1" } else { "0" });
}
