// The commit is computed here, not in rex-core, so a new commit rebuilds
// only this binary.
include!("../../build/git_revision.rs");

fn main() {
    emit_git_revision();
    build_install_status();
}

fn build_install_status() {
    for source in [
        "release_status_bundle.py",
        "recovery_release.py",
        "recovery-release.in.sh",
        "recovery-pins-v1.txt",
        "release_install_status.py",
        "release_enrollment.py",
        "release_generations.py",
        "release_manifest.py",
        "release_payload.py",
        "release_ownership.py",
        "release_verify.py",
        "release_discovery_trust.py",
        "release_update_feed.py",
        "release_apply_update.py",
        "release/sigstore-discovery-v1.json",
        "release/sigstore-trusted-root.json",
    ] {
        println!("cargo:rerun-if-changed=../../scripts/{source}");
    }
    println!("cargo:rerun-if-env-changed=REX_OX_TEST_STATUS_HELPER");
    let program = if let Some(path) = std::env::var_os("REX_OX_TEST_STATUS_HELPER") {
        assert_eq!(std::env::var("PROFILE").as_deref(), Ok("debug"), "fixture builds must use the dev profile");
        println!("cargo:rerun-if-changed={}", Path::new(&path).display());
        std::fs::read(path).expect("read the rendered test status helper")
    } else {
        let rendered = Command::new("python3")
            .args(["-I", "-B", "../../scripts/release_status_bundle.py"])
            .output()
            .expect("run the status renderer with Python 3");
        assert!(rendered.status.success(), "render install status: {}", String::from_utf8_lossy(&rendered.stderr));
        rendered.stdout
    };
    let out = std::env::var_os("OUT_DIR").expect("cargo sets OUT_DIR");
    std::fs::write(Path::new(&out).join("install-status.py"), program).expect("write the embedded status program");
}
