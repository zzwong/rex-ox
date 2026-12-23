use std::{
    os::unix::fs::symlink,
    path::Path,
    sync::atomic::{AtomicUsize, Ordering},
};

use super::*;

#[test]
fn install_seeds_both_slots_before_the_first_window() {
    let name = "install_seeds_both_slots_before_the_first_window";
    if !crate::workspace::tests::test_workspace_child(module_path!(), name, |_, home| {
        let dir = home.join("config/ghostty");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("config.ghostty"), "background = #123456").unwrap();
    }) {
        return;
    }
    let app = gpui_kit::TestAppContext::single();
    let (_reader, updates) = start();
    app.update(|cx| {
        updates.install(cx);
        let pair = snapshot();
        assert_eq!((pair.light.theme.bg, pair.dark.theme.bg), (0x123456, 0x123456));
    });
}

#[test]
fn burst_deadline_and_in_flight_invalidation() {
    let start = Instant::now();
    let mut pending = Pending::default();
    assert!(pending.current());
    pending.event(start, false);
    assert!(!pending.current());
    pending.event(start + Duration::from_millis(90), true);
    assert_eq!(pending.deadline(), Some(start + Duration::from_millis(240)));
    for i in 2..=10 {
        pending.event(start + Duration::from_millis(i * 95), false);
    }
    assert_eq!(pending.deadline(), Some(start + MAX_BURST));
    assert!(pending.rebuild);
    pending.burst = None;
    assert!(pending.current());
    pending.stopped = true;
    assert!(!pending.current());
}

struct Reader {
    _owner: Observer,
    value: watch::Receiver<Arc<Palettes>>,
    scans: Arc<AtomicUsize>,
    notices: mpsc::Receiver<&'static str>,
}

impl Reader {
    fn start(root: &Path) -> Self {
        let root = root.to_owned();
        let roots = ["ghostty/config.ghostty", "ghostty/config"].map(|p| root.join(p));
        let dirs = ["low", "high"].map(|p| root.join(p));
        let wake = Arc::<Wake>::default();
        let (tx, value) = watch::channel(Arc::default());
        let scans = Arc::<AtomicUsize>::default();
        let (status, notices) = mpsc::channel();
        let signal = wake.clone();
        let count = scans.clone();
        let worker = thread::spawn(move || {
            observe(
                || {
                    count.fetch_add(1, Ordering::SeqCst);
                    follow::resolve(&roots, &dirs, &root, Some(&root))
                },
                &signal,
                &tx,
                None,
                |message| {
                    let _ = status.send(message);
                },
            );
        });
        Self { _owner: Observer { wake, worker: Some(worker) }, value, scans, notices }
    }

    fn expect(&mut self, color: u32) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !self.value.has_changed().unwrap() {
            assert!(Instant::now() < deadline, "waiting for {color:06x}");
            thread::sleep(Duration::from_millis(10));
        }
        let pair = self.value.borrow_and_update();
        assert_eq!((pair.light.theme.bg, pair.dark.theme.bg), (color, color));
    }

    fn unchanged(&self) {
        thread::sleep(QUIET * 3);
        assert!(!self.value.has_changed().unwrap());
    }
}

#[test]
fn follows_replacements_includes_candidates_and_missing_parents() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut reader = Reader::start(root);
    reader.unchanged();
    let dir = root.join("ghostty");
    fs::create_dir(&dir).unwrap();
    let config = dir.join("config");
    fs::write(&config, "background = #101010").unwrap();
    reader.expect(0x101010);
    let replace = dir.join("replacement");
    fs::write(&replace, "config-file = colors").unwrap();
    fs::rename(replace, &config).unwrap();
    reader.notices.recv_timeout(Duration::from_secs(5)).unwrap();
    reader.unchanged();
    let colors = dir.join("colors");
    fs::write(&colors, "background = #202020").unwrap();
    reader.expect(0x202020);
    fs::write(&colors, "background = broken").unwrap();
    reader.notices.recv_timeout(Duration::from_secs(5)).unwrap();
    fs::write(&colors, "background = still-broken").unwrap();
    reader.unchanged();
    assert!(reader.notices.try_recv().is_err());
    fs::write(&colors, "background = #202020").unwrap();
    reader.expect(0x202020);
    fs::write(&colors, "background = #303030").unwrap();
    reader.expect(0x303030);
    fs::remove_file(&colors).unwrap();
    reader.unchanged();
    fs::write(&colors, "background = #404040").unwrap();
    reader.expect(0x404040);
    fs::create_dir(root.join("low")).unwrap();
    fs::write(root.join("low/Night"), "background = #505050").unwrap();
    fs::write(&config, "theme = Night").unwrap();
    reader.expect(0x505050);
    fs::create_dir(root.join("high")).unwrap();
    fs::write(root.join("high/Night"), "background = #606060").unwrap();
    reader.expect(0x606060);
    fs::write(dir.join("config.ghostty"), "background = #707070").unwrap();
    reader.expect(0x707070);
    fs::write(dir.join("config.ghostty"), "# new comment\nbackground = #707070").unwrap();
    reader.unchanged();
}

/// Omarchy stages the next theme beside the current one, removes the current
/// directory, then renames the staged one into place.
fn omarchy_switch(home: &Path, color: u32, pause: Duration) {
    let current = home.join(".local/state/omarchy/current");
    let next = current.join("next-theme");
    let _ = fs::remove_dir_all(&next);
    fs::create_dir_all(next.join("backgrounds")).unwrap();
    fs::write(next.join("backgrounds/1.png"), [0; 64]).unwrap();
    fs::write(next.join("ghostty.conf"), format!("background = #{color:06x}\nforeground = #c0caf5\n")).unwrap();
    fs::write(next.join("colors.toml"), format!("background = \"#{color:06x}\"\n")).unwrap();
    let _ = fs::remove_dir_all(current.join("theme"));
    thread::sleep(pause);
    fs::rename(&next, current.join("theme")).unwrap();
    fs::write(current.join("theme.name"), format!("{color:06x}\n")).unwrap();
}

#[test]
fn follows_omarchy_theme_directory_swaps_and_a_switch_while_closed() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    fs::create_dir(home.join("ghostty")).unwrap();
    fs::write(
        home.join("ghostty/config"),
        "font-size = 11\nconfig-file = ?\"~/.local/state/omarchy/current/theme/ghostty.conf\"\n",
    )
    .unwrap();
    omarchy_switch(home, 0x111111, Duration::ZERO);
    let mut reader = Reader::start(home);
    reader.expect(0x111111);
    for color in [0x222222, 0x333333, 0x444444] {
        omarchy_switch(home, color, Duration::ZERO);
        reader.expect(color);
    }
    // A scan between the removal and the rename finds no palette and keeps
    // the old one; the rename must still be noticed.
    omarchy_switch(home, 0x555555, QUIET * 3);
    reader.expect(0x555555);
    assert!(reader.notices.try_recv().is_err());
    drop(reader);
    omarchy_switch(home, 0x666666, Duration::ZERO);
    Reader::start(home).expect(0x666666);
}

#[test]
fn missing_config_stops_following_before_its_colors_expire() {
    let mut previous = Palettes::default();
    previous.light.theme.bg = 0x101010;
    previous.dark.theme.bg = 0x202020;
    previous.light.from_config = true;
    previous.dark.from_config = true;
    let now = Instant::now();
    let due = now + REMOVED;

    assert!(removal_palette(now, due, &previous, false).is_none());
    let held = removal_palette(now, due, &previous, true).expect("publish missing config during grace");
    for dark in [false, true] {
        assert!(!held.slot(dark).from_config);
        assert_eq!(held.slot(dark).theme.bg, previous.slot(dark).theme.bg);
    }
    assert!(removal_palette(due - Duration::from_millis(1), due, &held, true).is_none());
    assert!(removal_palette(due, due, &held, true).unwrap().same_presentation(&Palettes::default()));
}

#[test]
fn removing_the_colors_or_the_config_goes_back_to_the_apps_own_themes() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::create_dir(root.join("ghostty")).unwrap();
    let config = root.join("ghostty/config");
    let mut reader = Reader::start(root);
    for remove in [false, true] {
        fs::write(&config, "background = #101010\nfont-size = 11\n").unwrap();
        reader.expect(0x101010);
        if remove {
            fs::remove_file(&config).unwrap();
        } else {
            fs::write(&config, "font-size = 11\n").unwrap();
            reader.unchanged();
        }
        let deadline = Instant::now() + REMOVED + Duration::from_secs(5);
        let pair = loop {
            let pair = reader.value.borrow_and_update().clone();
            if pair.same_presentation(&Palettes::default()) {
                break pair;
            }
            assert!(Instant::now() < deadline, "waiting for the app's own themes");
            thread::sleep(Duration::from_millis(10));
        };
        assert!([false, true].map(|dark| pair.slot(dark).from_config).into_iter().all(|followed| !followed));
        reader.unchanged();
    }
    assert!(reader.notices.try_recv().is_err());
}

#[test]
fn directory_link_swap_watches_new_target_and_releases_old_one() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for (dir, color) in [("one", "111111"), ("two", "222222")] {
        fs::create_dir(root.join(dir)).unwrap();
        fs::write(root.join(dir).join("config"), format!("background = #{color}")).unwrap();
    }
    symlink("one", root.join("ghostty")).unwrap();
    let mut reader = Reader::start(root);
    reader.expect(0x111111);
    symlink("two", root.join("link")).unwrap();
    fs::rename(root.join("link"), root.join("ghostty")).unwrap();
    reader.expect(0x222222);
    fs::write(root.join("two/config"), "background = #333333").unwrap();
    reader.expect(0x333333);
    let scans = reader.scans.load(Ordering::SeqCst);
    fs::write(root.join("one/config"), "background = #444444").unwrap();
    reader.unchanged();
    assert_eq!(scans, reader.scans.load(Ordering::SeqCst));
}

#[test]
fn replacing_a_generated_theme_updates_only_followed_slots() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::create_dir(root.join("ghostty")).unwrap();
    fs::create_dir(root.join("low")).unwrap();
    fs::write(root.join("ghostty/config"), "theme = noctalia").unwrap();
    let mut reader = Reader::start(root);
    reader.notices.recv_timeout(Duration::from_secs(5)).unwrap();

    let settings = Settings { theme_light: Some("Paper".into()), ..Settings::default() };
    let file = root.join("low/noctalia");
    let staged = root.join("staged");
    for (bg, fg) in [(0x112233, 0xeeeeee), (0xfefefe, 0x222222), (0x112233, 0xeeeeee)] {
        fs::write(&staged, format!("background = #{bg:06x}\nforeground = #{fg:06x}\npalette = 15=#{fg:06x}\n"))
            .unwrap();
        fs::rename(&staged, &file).unwrap();
        reader.expect(bg);
        let choices = Choices { settings: &settings, base: reader.value.borrow().clone() };
        assert!(choices.followed(false).is_none());
        assert_eq!(choices.theme(false).bg, Theme::paper().bg);
        assert_eq!(choices.followed(true).unwrap().label, "noctalia");
        let theme = choices.theme(true);
        assert_eq!((theme.bg, theme.fg, theme.ansi[15]), (bg, fg, fg));
    }
}

#[test]
fn follows_a_name_change_with_identical_colors() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::create_dir(root.join("ghostty")).unwrap();
    fs::create_dir(root.join("low")).unwrap();
    for name in ["First", "Second"] {
        fs::write(root.join("low").join(name), "background = #123456").unwrap();
    }
    let config = root.join("ghostty/config");
    fs::write(&config, "theme = First").unwrap();
    let mut reader = Reader::start(root);
    reader.expect(0x123456);
    fs::write(config, "theme = Second").unwrap();
    reader.expect(0x123456);
    assert_eq!(reader.value.borrow().dark.theme.name, "Second");
}

#[test]
fn color_equivalence_covers_effective_extended_colors_and_both_slots() {
    let pair = Palettes::default();
    let mut next = Palettes::default();
    next.light.theme.name = "another name".into();
    let original = next.dark.theme.extended_colors()[0];
    next.dark.theme.extended.overrides.insert(16, original);
    assert!(pair.same_colors(&next));
    assert!(!pair.same_presentation(&next));
    next.light.theme.name = pair.light.theme.name.clone();
    next.light.label = "another label".into();
    assert!(!pair.same_presentation(&next));
    next.light.label = pair.light.label.clone();
    assert!(pair.same_presentation(&next));
    next.light.direct_colors = true;
    assert!(!pair.same_presentation(&next));
    next.light.direct_colors = false;
    next.dark.from_config = true;
    assert!(!pair.same_presentation(&next));
    next.dark.theme.extended.overrides.insert(16, original ^ 1);
    assert!(!pair.same_colors(&next));
    assert!(pair.dark.theme.same_colors(&next.dark.theme, false));
    next.light.theme.selection ^= 1;
    assert!(!pair.light.theme.same_colors(&next.light.theme, true));

    let settings = Settings { theme_dark: Some("Paper".into()), ..Default::default() };
    let choice = Choices { settings: &settings, base: Arc::new(next) };
    assert!(choice.followed(true).is_none());
    assert_eq!(choice.name(true), "Paper");
    assert!(choice.followed(false).is_some());
    assert_eq!(choice.theme(true), Theme::paper());
    assert_ne!(choice.theme(false).selection, Theme::paper().selection);
}

#[test]
fn superseded_or_stopped_scan_cannot_publish() {
    for stop in [false, true] {
        let wake = Arc::<Wake>::default();
        let (send, value) = watch::channel(Arc::default());
        let (scanning, started) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        let signal = wake.clone();
        let (ready, initial) = mpsc::sync_channel(1);
        let worker = thread::spawn(move || {
            let mut scans = 0;
            observe(
                || {
                    let mut pair = Palettes::default();
                    if scans >= 2 {
                        scanning.send(()).unwrap();
                        wait.recv_timeout(Duration::from_secs(5)).unwrap();
                        pair.dark.theme.bg = 0x123456;
                    }
                    scans += 1;
                    Resolution { palettes: Ok(Some(pair)), config_missing: false, dependencies: BTreeSet::new() }
                },
                &signal,
                &send,
                Some(ready),
                |_| {},
            );
        });
        initial.recv_timeout(Duration::from_secs(5)).unwrap();
        wake.event(false);
        started.recv_timeout(Duration::from_secs(5)).unwrap();
        if stop {
            wake.stop();
        } else {
            wake.event(false);
        }
        release.send(()).unwrap();
        if !stop {
            started.recv_timeout(Duration::from_secs(5)).unwrap();
            assert!(!value.has_changed().unwrap());
            wake.stop();
            release.send(()).unwrap();
        }
        worker.join().unwrap();
        assert_eq!(value.borrow().dark.theme, Theme::kiln());
    }
}
