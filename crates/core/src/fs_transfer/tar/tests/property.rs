use std::{fs, path::Path};

use anyhow::Context;

use super::*;
use crate::{
    fs_transfer::local::{Staging, tests::scratch},
    property::{SplitMix64, seeds},
};

fn feed(reader: &mut Reader, staging: &mut Staging, bytes: &[u8], rng: &mut SplitMix64) -> Result<Counts> {
    let max_chunk = [13, BLOCK - 1, 2 * BLOCK][rng.index(3)];
    let mut at = 0;
    while at < bytes.len() {
        if rng.index(4) == 0 {
            reader.push(&[], staging).with_context(|| format!("empty chunk at {at}"))?;
        }
        let end = (at + 1 + rng.index(max_chunk)).min(bytes.len());
        reader.push(&bytes[at..end], staging).with_context(|| format!("bytes {at}..{end}"))?;
        at = end;
    }
    reader.finish().with_context(|| format!("end of stream at {at}"))
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    names.sort_unstable();
    names
}

fn checksum(header: &mut [u8]) {
    header[148..156].fill(b' ');
    let sum: u32 = header.iter().map(|&b| u32::from(b)).sum();
    header[148..155].copy_from_slice(format!("{sum:06o}\0").as_bytes());
}

fn link(name: &[u8], flag: u8, target: &[u8]) -> Vec<u8> {
    let mut h = raw(name, flag, 0);
    h[157..157 + target.len()].copy_from_slice(target);
    checksum(&mut h);
    h
}

#[test]
fn property_tar_staging() {
    for seed in seeds(32) {
        let mut rng = SplitMix64(seed);
        let dir = scratch("property-tar");
        let dest = dir.join("dest");
        let outside = dir.join("outside");
        fs::create_dir(&dest).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("kept"), b"outside the archive").unwrap();

        let size = 1 + rng.index(2 * BLOCK);
        let body: Vec<_> = (0..size).map(|_| rng.index(256) as u8).collect();
        let filename: String = (0..(101 + rng.index(100))).map(|_| (b'a' + rng.index(26) as u8) as char).collect();
        let mut complete = raw(b"tree/", b'5', 0);
        complete.extend(header(&member(&format!("tree/{filename}"), Kind::File, size as u64)));
        let body_at = complete.len();
        complete.extend(&body);
        complete.resize(complete.len() + padding(size as u64) as usize, 0);
        let link_at = complete.len();
        let nested_link = link(b"tree/alias", b'2', b"../../../../outside");
        complete.extend(&nested_link);
        complete.extend(raw(b"tree/empty/", b'5', 0));
        complete.extend(END);
        let declared = counts(1, 4, size as u64);

        // Sample a cut in each part of the archive, including the end blocks.
        let cut_points = [
            0,
            BLOCK,
            2 * BLOCK,
            body_at,
            body_at + size,
            link_at,
            complete.len() - END.len(),
            complete.len() - BLOCK,
            complete.len(),
        ];
        let cuts: Vec<_> = cut_points
            .windows(2)
            .filter(|span| span[0] < span[1])
            .map(|span| span[0] + rng.index(span[1] - span[0]))
            .collect();

        let mut refuse = |case: &str, bytes: &[u8], declared, limits, expected: Result<&str, OverLimit>| {
            let context = format!("tar seed {seed}, {case}");
            let mut staging = Staging::new(&dest).unwrap();
            let mut reader = Reader::new(declared, limits);
            // Publication is only reachable after every push and finish succeed.
            let result = feed(&mut reader, &mut staging, bytes, &mut rng).and_then(|_| staging.publish("bundle"));
            let err = result.expect_err(&context);
            match expected {
                Ok(why) => assert!(
                    err.downcast_ref::<BadArchive>().is_some_and(|err| err.0.contains(why)),
                    "{context}: {err:#}"
                ),
                Err(limit) => assert_eq!(err.downcast_ref::<OverLimit>(), Some(&limit), "{context}: {err:#}"),
            }
            assert!(names(&dest).is_empty(), "{context}: published files or leftover staging");
            assert_eq!(names(&dir), ["dest", "outside"], "{context}");
            assert_eq!(names(&outside), ["kept"], "{context}: wrote outside staging");
            assert_eq!(fs::read(outside.join("kept")).unwrap(), b"outside the archive", "{context}");
        };

        // Put failures after a complete file as well as at EOF, so rejecting
        // a later member has to discard files already staged.
        let prefix = &complete[..link_at];
        let absolute_path = outside.join(format!("absolute-{filename}"));
        let absolute = header(&member(absolute_path.to_str().unwrap(), Kind::File, 0));
        let relative = format!("../../../outside/relative-{seed}");
        let duplicate = header(&member(&format!("tree/{filename}"), Kind::File, 0));
        let through_link = [&nested_link[..], &raw(b"tree/alias/child", b'0', 0)].concat();
        let oversized_extension = raw(b"PaxHeaders/x", b'x', MAX_EXTENSION + size as u64);
        let oversized_file = raw(b"another", b'0', LIMITS.content + 1);
        let overflow = [pax_size(u64::MAX - size as u64 + 1), raw(b"another", b'0', 0)].concat();
        let unlimited_content = Limits { content: u64::MAX, ..LIMITS };
        for (case, tail, limits, expected) in [
            ("relative escape", raw(relative.as_bytes(), b'0', 0), LIMITS, Ok("relative path")),
            ("absolute escape", absolute, LIMITS, Ok("absolute path")),
            ("root symlink", link(b"alias", b'2', b"../../../outside/kept"), LIMITS, Ok("symbolic link")),
            ("hardlink", link(b"tree/alias", b'1', b"../../../../outside/kept"), LIMITS, Ok("hard link")),
            ("child under symlink", through_link, LIMITS, Ok("before its directory")),
            ("duplicate", duplicate, LIMITS, Ok("appears twice")),
            ("oversized extension", oversized_extension, LIMITS, Ok("extended header is too long")),
            (
                "oversized file",
                oversized_file,
                LIMITS,
                Err(OverLimit::content(LIMITS.content, LIMITS.content + size as u64 + 1)),
            ),
            ("content count overflow", overflow, unlimited_content, Err(OverLimit::content(u64::MAX, u64::MAX))),
        ] {
            refuse(case, &[prefix, &tail, &END].concat(), counts(2, 4, size as u64), limits, expected);
        }
        refuse("trailing garbage", &[complete.as_slice(), &[1]].concat(), declared, LIMITS, Ok("follows the end"));
        for cut in cuts {
            refuse(&format!("truncated at {cut}"), &complete[..cut], declared, LIMITS, Ok("ended early"));
        }

        let mut staging = Staging::new(&dest).unwrap();
        let mut reader = Reader::new(declared, LIMITS);
        let result = feed(&mut reader, &mut staging, &complete, &mut rng);
        assert_eq!(result.unwrap_or_else(|e| panic!("tar seed {seed}, valid archive: {e:#}")), declared);
        assert_eq!((reader.content(), reader.skipped_links()), (size as u64, 1), "tar seed {seed}");
        assert!(!dest.join("tree").exists(), "tar seed {seed}: published before commit");
        let published = staging.publish("bundle").unwrap();
        assert_eq!(published, dest.join("tree"), "tar seed {seed}");
        assert_eq!(names(&dest), ["tree"], "tar seed {seed}");
        let mut expected_names = ["empty", filename.as_str()];
        expected_names.sort_unstable();
        assert_eq!(names(&published), expected_names, "tar seed {seed}");
        assert!(published.join("empty").is_dir(), "tar seed {seed}");
        assert_eq!(fs::read(published.join(filename)).unwrap(), body, "tar seed {seed}");
        assert_eq!(names(&outside), ["kept"], "tar seed {seed}");
        assert_eq!(fs::read(outside.join("kept")).unwrap(), b"outside the archive", "tar seed {seed}");
    }
}
