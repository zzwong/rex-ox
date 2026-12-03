// The commit is computed here, not in rex-core, so a new commit rebuilds
// only this binary.
include!("../../build/git_revision.rs");

fn main() {
    emit_git_revision();
}
