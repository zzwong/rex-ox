// The commit is computed here, not in rex-core, so a new commit rebuilds
// only this binary.
include!("../../build/git_revision.rs");

fn main() {
    emit_git_revision();

    // GitHub strips punctuation and turns each space in the dated heading into a hyphen.
    let version = env!("CARGO_PKG_VERSION");
    let heading = format!("## [{version}] - ");
    let anchor = include_str!("../../CHANGELOG.md")
        .lines()
        .find_map(|line| line.strip_prefix(&heading))
        .map_or_else(|| "unreleased".to_owned(), |date| format!("{}---{date}", version.replace('.', "")));
    println!("cargo:rustc-env=CHANGELOG_ANCHOR={anchor}");
}
