use super::super::{
    card::phase_label,
    tests::{binding, titles},
};
use super::*;

fn download(names: &[&str]) -> Offer {
    Offer {
        id: 1,
        binding: binding(),
        dir: "/home/u/src/app".into(),
        what: What::Download { names: names.iter().map(|n| (*n).to_owned()).collect(), to: "/data/inbox".into() },
    }
}

#[::core::prelude::v1::test]
fn a_download_names_its_host_source_and_destination_before_it_starts() {
    let one = download(&["part.bin"]);
    assert_eq!(one.question(), "Download from Studio?");
    assert_eq!(
        one.detail(),
        (
            vec!["part.bin".to_owned(), "from ~/src/app on Studio".to_owned()],
            "Saved in /data/inbox. Nothing there is replaced.".to_owned()
        )
    );
    let two = download(&["notes", "part.bin"]);
    assert_eq!(two.question(), "Download from Studio?");
    assert_eq!(two.detail().0[0], "2 items: notes and part.bin");
    assert_eq!(two.detail().1, "Saved in a new “app” folder in /data/inbox. Nothing there is replaced.");
    let page = Page::Confirm(Box::new(two));
    assert_eq!(titles(&page), ["Cancel", "Download", "Choose Another Folder…"]);
    // Enter on the row the card opens on sends nothing.
    assert_eq!(page.rows().0[0].action, Action::Back);
    assert_eq!(page.chip(), "Download");
}

#[::core::prelude::v1::test]
fn an_upload_says_what_it_can_replace_and_asks_with_cancel_first() {
    let dir = tempfile::tempdir().unwrap();
    let notes = dir.path().join("notes");
    std::fs::create_dir_all(notes.join("empty")).unwrap();
    std::fs::write(notes.join("a.txt"), b"hello").unwrap();
    let part = dir.path().join("part.bin");
    std::fs::write(&part, vec![7u8; 2048]).unwrap();
    let what = What::upload(&[notes, part]).unwrap();
    let offer = Offer { id: 2, binding: binding(), dir: "/home/u/src/app".into(), what };
    assert_eq!(offer.question(), "Upload to Studio?");
    let (lines, note) = offer.detail();
    assert_eq!(lines, ["2 items: notes and part.bin", "to ~/src/app on Studio"]);
    assert_eq!(
        note,
        "4 files and folders, 2.0 KiB. Files there with the same names are replaced, and folders are merged."
    );
    let page = Page::Confirm(Box::new(offer));
    assert_eq!(titles(&page), ["Cancel", "Upload"]);
    assert_eq!(page.rows().0[0].action, Action::Back);
    assert_eq!(page.enter_label(Choice::Start), "Upload");

    let source = Page::Source { binding: binding(), dir: "/srv/www".into() };
    assert_eq!(titles(&source), ["Choose Files…", "Choose Folders…"]);
    assert_eq!(source.rows().1, "Upload to /srv/www on Studio");
    assert_eq!(source.detail(), None);
}

#[::core::prelude::v1::test]
fn an_upload_confirmation_counts_skipped_entries() {
    let dir = tempfile::tempdir().unwrap();
    let notes = dir.path().join("notes");
    std::fs::create_dir(&notes).unwrap();
    std::fs::write(notes.join("note.txt"), b"hello").unwrap();
    for (name, skipped) in
        [("alias", "1 link or special file is left out."), ("second-alias", "2 links or special files are left out.")]
    {
        std::os::unix::fs::symlink("note.txt", notes.join(name)).unwrap();
        let what = What::upload(std::slice::from_ref(&notes)).unwrap();
        let offer = Offer { id: 2, binding: binding(), dir: "/home/u/src/app".into(), what };
        assert_eq!(
            offer.detail().1,
            format!(
                "2 files and folders, 5 bytes. {skipped} Files there with the same names are replaced, and folders are merged."
            )
        );
    }
}

#[::core::prelude::v1::test]
fn a_mixed_upload_selection_shares_one_content_limit() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("folder");
    let file = dir.path().join("file");
    std::fs::create_dir(&folder).unwrap();
    std::fs::File::create(folder.join("nested")).unwrap().set_len(60 << 20).unwrap();
    std::fs::File::create(&file).unwrap().set_len(41 << 20).unwrap();
    let Err(error) = What::upload(&[folder, file]) else { panic!("selection exceeds the aggregate limit") };
    assert_eq!(reason(&error), "One transfer carries at most 100 MiB.");
}

#[::core::prelude::v1::test]
fn a_second_job_is_offered_the_running_one_instead() {
    let page = Page::Running { id: 1, direction: Direction::Upload, finishing: false };
    assert_eq!(titles(&page), ["Keep Going", "Cancel Upload"]);
    assert_eq!(page.rows().1, "An upload is running");
    assert_eq!(page.rows().0[1].action, Action::Transfer(Choice::Stop));
    let finishing = Page::Running { id: 1, direction: Direction::Upload, finishing: true };
    assert_eq!(titles(&finishing), ["Keep Waiting"]);
    assert_eq!(finishing.rows().1, "Finishing upload on the server…");
    assert_eq!(finishing.rows().0[0].action, Action::Back);
    assert_eq!(
        Page::Running { id: 1, direction: Direction::Download, finishing: false }.rows().1,
        "A download is running"
    );
}

#[::core::prelude::v1::test]
fn labels_are_bounded_and_carry_nothing_that_hides_text() {
    assert_eq!(shown_name("a\u{202e}b\nc"), "a_b_c");
    let long = shown_name(&"x".repeat(80));
    assert_eq!(long.chars().count(), 27);
    assert!(long.contains('…'));
    let names: Vec<String> = ["a", "b", "c", "d", "e"].iter().map(|n| (*n).to_owned()).collect();
    assert_eq!(listed(&names[..1]), "a");
    assert_eq!(listed(&names[..3]), "3 items: a, b and c");
    assert_eq!(listed(&names), "5 items: a, b, c and 2 more");
    assert_eq!(counted(&names[..1]), "a");
    assert_eq!(counted(&names), "5 items");
    assert_eq!(
        [size_label(0), size_label(1), size_label(1023), size_label(76_805), size_label(100 << 20)],
        ["0 bytes", "1 byte", "1023 bytes", "75.0 KiB", "100 MiB"]
    );
    let copying = Progress { phase: Phase::Copying, done: 1 << 20, total: 3 << 20 };
    assert_eq!(phase_label(Direction::Download, copying), "Copying 1 MiB of 3 MiB");
    assert_eq!(bundle_name("/home/u/src/app"), "app");
    assert_eq!(bundle_name("/"), "Rex Download");
    assert_eq!(bundle_name("/srv/a\nb"), "Rex Download");
}
