//! Files with the same content. Only files of the user, outside hidden and developer folders.

use crate::config::Developer;
use crate::finder;
use std::collections::{HashMap, HashSet};
use std::fs::{File, read_dir};
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// Smaller ones bring no space worth the time.
const SMALLEST: u64 = 1 << 20;
const GROUPS: usize = 200;

#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub size: u64,
    /// With the time of the last change, oldest first.
    pub files: Vec<(PathBuf, i64)>,
}

impl Group {
    /// Space that is used more than once.
    pub fn extra(&self) -> u64 {
        self.size * (self.files.len() as u64 - 1)
    }
}

fn fill(f: &mut File, buffer: &mut [u8]) -> Option<usize> {
    let mut n = 0;
    while n < buffer.len() {
        match f.read(&mut buffer[n..]).ok()? {
            0 => break,
            k => n += k,
        }
    }
    Some(n)
}

/// Compares every byte.
pub fn is_same(a: &Path, b: &Path, stop: &AtomicBool) -> bool {
    let compare = || {
        let (mut a, mut b) = (File::open(a).ok()?, File::open(b).ok()?);
        let (ma, mb) = (a.metadata().ok()?, b.metadata().ok()?);
        // Two names of one file: removing one of them frees nothing.
        if !ma.is_file() || ma.len() != mb.len() || (ma.dev(), ma.ino()) == (mb.dev(), mb.ino()) {
            return None;
        }
        let (mut x, mut y) = (vec![0; 128 << 10], vec![0; 128 << 10]);
        loop {
            let (n, m) = (fill(&mut a, &mut x)?, fill(&mut b, &mut y)?);
            if stop.load(Ordering::Relaxed) || x[..n] != y[..m] {
                return None;
            }
            if n == 0 {
                return Some(());
            }
        }
    };
    compare().is_some()
}

fn beginning(p: &Path) -> Option<Vec<u8>> {
    let mut b = vec![0; 4096];
    let n = fill(&mut File::open(p).ok()?, &mut b)?;
    b.truncate(n);
    Some(b)
}

/// Splits files of one size into groups with the same content.
fn split(files: Vec<(PathBuf, i64)>, stop: &AtomicBool) -> Vec<Vec<(PathBuf, i64)>> {
    let mut starts: HashMap<Vec<u8>, Vec<Vec<(PathBuf, i64)>>> = HashMap::new();
    for f in files {
        let Some(b) = beginning(&f.0) else { continue };
        let groups = starts.entry(b).or_default();
        match groups.iter_mut().find(|g| is_same(&g[0].0, &f.0, stop)) {
            Some(g) => g.push(f),
            None => groups.push(vec![f]),
        }
    }
    starts.into_values().flatten().filter(|g| g.len() > 1).collect()
}

/// The groups that waste the most space first.
pub fn find(root: &Path, c: &Developer, stop: &AtomicBool, mut progress: impl FnMut(&Path)) -> Vec<Group> {
    let mut sizes: HashMap<u64, Vec<(PathBuf, i64)>> = HashMap::new();
    let mut seen = HashSet::new();
    let device = std::fs::symlink_metadata(root).map(|m| m.dev()).unwrap_or(0);
    let skip: Vec<PathBuf> = c.skip.iter().map(|s| finder::expand(s)).chain([root.join("snap")]).collect();
    let mut open = vec![root.to_path_buf()];
    while let Some(dir) = open.pop() {
        progress(&dir);
        for e in read_dir(&dir).into_iter().flatten().flatten() {
            if stop.load(Ordering::Relaxed) {
                return vec![];
            }
            // What tools keep in hidden folders is not for people to sort out. Links are not followed.
            if e.file_name().as_encoded_bytes().starts_with(b".") {
                continue;
            }
            let Ok(m) = e.metadata() else { continue };
            let path = e.path();
            if m.is_dir() {
                if m.dev() == device && !skip.contains(&path) && finder::kind_of(&path, &c.kinds).is_none() {
                    open.push(path);
                }
            } else if m.is_file() && m.len() >= SMALLEST && (m.nlink() == 1 || seen.insert(m.ino())) {
                sizes.entry(m.len()).or_default().push((path, m.mtime()));
            }
        }
    }
    let mut v = vec![];
    for (size, files) in sizes.into_iter().filter(|(_, f)| f.len() > 1) {
        progress(&files[0].0);
        for mut files in split(files, stop) {
            files.sort_by(|a, b| (a.1, &a.0).cmp(&(b.1, &b.0)));
            v.push(Group { size, files });
        }
    }
    if stop.load(Ordering::Relaxed) {
        return vec![];
    }
    v.sort_by_key(|g| std::cmp::Reverse(g.extra()));
    v.truncate(GROUPS);
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{create_dir_all, hard_link, write};

    #[test]
    fn finds_only_real_copies() {
        let d = std::env::temp_dir().join(format!("resguard-test-duplicates-{}", std::process::id()));
        create_dir_all(d.join("sub/.hidden")).unwrap();
        let mut a = vec![7u8; 3 << 20];
        write(d.join("a"), &a).unwrap();
        write(d.join("sub/copy"), &a).unwrap();
        write(d.join("sub/.hidden/copy"), &a).unwrap();
        hard_link(d.join("a"), d.join("same file")).unwrap();
        // Same size and beginning, another end.
        *a.last_mut().unwrap() = 8;
        write(d.join("other"), &a).unwrap();
        write(d.join("small"), b"x").unwrap();
        write(d.join("small 2"), b"x").unwrap();
        let c = crate::config::Config::default().developer;
        let go = AtomicBool::new(false);
        let g = find(&d, &c, &go, |_| ());
        assert_eq!((g.len(), g[0].files.len(), g[0].extra()), (1, 2, 3 << 20));
        assert!(g[0].files.iter().any(|f| f.0 == d.join("sub/copy")));
        assert!(!is_same(&d.join("a"), &d.join("same file"), &go), "one file with two names");
        assert!(!is_same(&d.join("a"), &d.join("gone"), &go));
        assert!(find(&d, &c, &AtomicBool::new(true), |_| ()).is_empty());
        std::fs::remove_dir_all(d).unwrap();
    }
}
