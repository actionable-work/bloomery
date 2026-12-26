use super::*;
use std::cell::Cell;
use std::fs;

thread_local! {
    pub(super) static TIME_READS: Cell<usize> = const { Cell::new(0) };
}

fn fixture(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("snapshot-{name}-{}", std::process::id()));
    fs::create_dir(&path).unwrap();
    TIME_READS.set(0);
    path
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-SNAPSHOT-019"))]
fn undated_directories_skip_timestamp_reads() {
    let root = fixture("undated");
    fs::create_dir(root.join("nested")).unwrap();
    fs::write(root.join("nested/flake.nix"), "{}").unwrap();
    for i in 0..32 {
        fs::write(root.join(format!("file-{i}")), "").unwrap();
    }
    let listing = Source::Directory(root.clone()).list().unwrap();
    assert_eq!(listing.files.len(), 33);
    assert_eq!(listing.last_modified(&root), None);
    let calls = TIME_READS.get();
    fs::remove_dir_all(root).unwrap();
    assert_eq!(calls, 0);
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-SNAPSHOT-019"))]
fn dated_directories_include_root_empty_directories_and_links() {
    let root = fixture("dated");
    let empty = root.join("empty");
    fs::create_dir(&empty).unwrap();
    fs::create_dir(root.join(".jj")).unwrap();
    fs::write(root.join("flake.nix"), "x: x.lastModifiedDate").unwrap();
    let file = root.join("data");
    fs::write(&file, "").unwrap();
    std::os::unix::fs::symlink("missing", root.join("link")).unwrap();
    let source = Source::Directory(root.clone());
    let mut time = start_second() + 3600;
    for path in [&file, &empty, &root] {
        time += 1;
        fs::File::open(path)
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(time))
            .unwrap();
        TIME_READS.set(0);
        assert_eq!(source.list().unwrap().last_modified(&root), Some(time));
        assert_eq!(TIME_READS.get(), 5);
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
#[cfg_attr(any(), bloomery("CLI-CHECK-SNAPSHOT-020"))]
fn unchanged_index_skips_the_publication_scan() {
    let root = fixture("publish");
    fs::write(root.join("data"), "source").unwrap();
    let files = BTreeSet::from([b"data".to_vec()]);
    let settled_at = start_second() + 3600;
    let open = || Index::open(&root, &root).unwrap();
    let first = open();
    fs::write(&first.private, "first").unwrap();
    first.keep(&root, &files, settled_at);
    assert_eq!(TIME_READS.replace(0), 1);
    let same = open();
    assert_eq!(fs::read(&same.private).unwrap(), b"first");
    same.keep(&root, &files, settled_at + 1);
    let calls = TIME_READS.replace(0);

    // A rewritten index still needs the same-second protection.
    let changed = open();
    fs::write(&changed.private, "changed").unwrap();
    changed.keep(&root, &files, 0);
    assert_eq!(fs::read(&first.shared).unwrap(), b"first");
    assert_eq!(TIME_READS.replace(0), 1);
    changed.keep(&root, &files, settled_at + 2);
    assert_eq!(fs::read(&first.shared).unwrap(), b"changed");
    assert_eq!(TIME_READS.get(), 1);
    fs::remove_dir_all(root).unwrap();
    assert_eq!(calls, 0);
}
