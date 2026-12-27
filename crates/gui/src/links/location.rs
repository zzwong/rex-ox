//! Compiler locations in plain terminal text. An unquoted relative name
//! needs a slash to distinguish it from a version or a URI scheme.

use std::ops::Range;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Location {
    pub path: String,
    pub coordinates: String,
}

impl Location {
    pub fn parse(text: &str) -> Option<Self> {
        if text.len() > 4096 {
            return None;
        }
        let (raw, numbers) = text.split_once(':')?;
        let path = if let Some(quote @ ('\'' | '"')) = raw.chars().next() {
            raw[1..].strip_suffix(quote)?
        } else {
            if !raw.contains('/') || raw.contains(' ') {
                return None;
            }
            raw
        };
        if path.starts_with('~')
            || path.contains("//")
            || !path.chars().all(|c| c.is_alphanumeric() || "/._-+ @".contains(c))
            || !path.rsplit('/').next()?.chars().any(char::is_alphabetic)
        {
            return None;
        }
        let mut parts = numbers.split(':');
        let valid = |n: &str| n.bytes().all(|b| b.is_ascii_digit()) && n.parse::<u32>().is_ok_and(|v| v > 0);
        if !valid(parts.next()?) || parts.next().is_some_and(|column| !valid(column)) || parts.next().is_some() {
            return None;
        }
        Some(Self { path: path.to_owned(), coordinates: numbers.to_owned() })
    }

    pub fn text(&self) -> String {
        format!("{}:{}", self.path, self.coordinates)
    }

    pub fn resolve(&self, cwd: Option<&str>) -> Option<String> {
        if self.path.starts_with('/') {
            return Some(self.path.clone());
        }
        let cwd = cwd.filter(|s| s.starts_with('/') && !s.chars().any(char::is_control))?;
        Some(crate::dirs::join(cwd, &self.path))
    }
}

// CJK prose often has no space between sentence punctuation and a source location.
fn separator(c: char) -> bool {
    c.is_whitespace() || "，。；：！？、（）【】「」『』《》〈〉［］｛｝".contains(c)
}

/// Never scan inside a failed token, including a quoted name with spaces.
pub(super) fn at(text: &str, at: usize) -> Option<Range<usize>> {
    let mut start = 0;
    while start <= at {
        let tail = text[start..].trim_start_matches(|c: char| separator(c) || "([{".contains(c));
        start = text.len() - tail.len();
        if start > at || tail.is_empty() {
            return None;
        }
        let after = match tail.chars().next()? {
            q @ ('\'' | '"') => start + 2 + tail[1..].find(q)?,
            _ => start,
        };
        let end = text[after..].find(separator).map_or(text.len(), |n| after + n);
        if end > at {
            let token = text[start..end].trim_end_matches([')', ']', '}', ',', ';', '.', '!', '?']);
            let token = token.strip_suffix(':').unwrap_or(token);
            let range = start..start + token.len();
            return (range.contains(&at) && Location::parse(token).is_some()).then_some(range);
        }
        start = end;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locations_keep_their_coordinates_and_need_a_known_base() {
        for (s, path, coordinates) in [
            ("can't build /work/src/main.c:3:4. now", "/work/src/main.c", "3:4"),
            (" --> src/工作.rs:52:7 ", "src/工作.rs", "52:7"),
            ("错误：（src/工作.rs:9:2）。下一行", "src/工作.rs", "9:2"),
            ("参照「/work/例.c:7」、続く", "/work/例.c", "7"),
            ("位置：'folder A/例.c':6，继续", "folder A/例.c", "6"),
            ("at ('folder A/name.rs':6),", "folder A/name.rs", "6"),
            ("error \"two words.c\":1:2", "two words.c", "1:2"),
        ] {
            let range = at(s, s.find(path).unwrap()).unwrap();
            let location = Location::parse(&s[range.clone()]).unwrap();
            assert_eq!(location.text(), format!("{path}:{coordinates}"));
            assert_eq!(location.resolve(None).is_some(), path.starts_with('/'));
            assert_eq!(location.resolve(Some("relative")), location.resolve(None));
            let resolved = if path.starts_with('/') { path.to_owned() } else { format!("/work/{path}") };
            assert_eq!(location.resolve(Some("/work")).unwrap(), resolved);
            for (i, _) in s.char_indices() {
                assert_eq!(at(s, i), range.contains(&i).then_some(range.clone()), "{s} at {i}");
            }
        }
    }

    #[test]
    fn unrelated_or_ambiguous_text_is_inert() {
        for s in [
            "v1.2.3:5",
            "14:33:12",
            "12/12/2026:4",
            "src/",
            "src/lib.rs",
            "src/lib.rs:",
            "src/lib.rs:0",
            "src/lib.rs:5:-2",
            "src/lib.rs:3:4:5",
            "src/lib.rs:2oops",
            "src/lib.rs:999999999999",
            "https://example.invalid/src/lib.rs:42",
            "file:///tmp/x.rs:2",
            "foo:a/b:1",
            "~/a.c:42",
            "//server/path:3",
            "'open path/x.c:2",
            "'ignored，path/x.c:2'",
            "'ignored，path/x.c:2",
            "错误：https://example.invalid/src/lib.rs:42。",
            "src/工作.rs：9：2",
        ] {
            assert!(s.char_indices().all(|(i, _)| at(s, i).is_none()), "{s}");
        }
    }
}
