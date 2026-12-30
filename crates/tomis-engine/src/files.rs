//! The files of images, containers and volumes, and what changed them.

use std::collections::{BTreeMap, HashMap};
use std::io::{self, Cursor, Read};
use std::ops::Bound;

use serde::Deserialize;
use tar::{Archive, EntryType};
use tokio::sync::mpsc;

/// Larger JSON isn't about the image.
const JSON_LIMIT: u64 = 16 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileChangeKind {
    Added,
    Changed,
    Deleted,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileChange {
    /// Without a slash at the start.
    pub path: String,
    pub kind: FileChangeKind,
    pub is_folder: bool,
    /// How much it takes up in this layer.
    pub size: u64,
}

/// Something in an image, a container or a volume.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredFile {
    /// Without a slash at the start.
    pub path: String,
    pub is_folder: bool,
    pub size: u64,
    /// The step of an image that wrote it last, counted from 0.
    pub step: Option<usize>,
    /// What a container did to it. A folder also counts as changed when only
    /// something in it did.
    pub change: Option<FileChangeKind>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImageFiles {
    /// What each step changed, and `None` for those that can't.
    pub steps: Vec<Option<Vec<FileChange>>>,
    /// What's there in the end, sorted by path.
    pub all: Vec<StoredFile>,
}

/// What there is after some of the layers, by path.
type Known = BTreeMap<String, Kept>;

#[derive(Clone, Copy, Debug)]
struct Kept {
    is_folder: bool,
    size: u64,
    step: usize,
}

/// Reads what another task sends, and ends when that's gone.
pub(crate) struct Chunks<T> {
    receiver: mpsc::Receiver<T>,
    current: Option<Cursor<T>>,
}

impl<T> Chunks<T> {
    pub fn new(receiver: mpsc::Receiver<T>) -> Self {
        Self {
            receiver,
            current: None,
        }
    }
}

impl<T: AsRef<[u8]>> Read for Chunks<T> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        loop {
            if let Some(current) = &mut self.current {
                let count = current.read(buffer)?;
                if count > 0 || buffer.is_empty() {
                    return Ok(count);
                }
            }
            match self.receiver.blocking_recv() {
                Some(chunk) => self.current = Some(Cursor::new(chunk)),
                None => return Ok(0),
            }
        }
    }
}

/// Something in a layer. A deleted file is one with a special name.
#[derive(Debug)]
struct Entry {
    path: String,
    is_folder: bool,
    size: u64,
}

/// `manifest.json`, which Docker and Podman both write.
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Manifest {
    config: String,
    layers: Vec<String>,
}

#[derive(Deserialize)]
struct Config {
    #[serde(default)]
    history: Vec<Step>,
}

#[derive(Deserialize)]
struct Step {
    #[serde(default)]
    empty_layer: bool,
}

/// Reads an exported image from start to end. What says how its parts belong
/// together can come last, so everything that may matter is kept until then.
pub(crate) fn read(image: impl Read) -> io::Result<ImageFiles> {
    let mut documents = HashMap::new();
    let mut layers = HashMap::new();
    let mut links = HashMap::new();
    for part in Archive::new(image).entries()? {
        let mut part = part?;
        let name = clean(&part.path_bytes());
        match part.header().entry_type() {
            EntryType::Regular => {}
            // Old versions of Docker store equal layers once.
            EntryType::Symlink | EntryType::Link => {
                if let Some(target) = part.link_name_bytes() {
                    links.insert(name, clean(&target).replace("../", ""));
                }
                continue;
            }
            _ => continue,
        }
        let mut start = Vec::new();
        part.by_ref().take(4).read_to_end(&mut start)?;
        if matches!(start.first(), Some(b'{' | b'[')) {
            if part.size() <= JSON_LIMIT {
                part.read_to_end(&mut start)?;
                documents.insert(name, start);
            }
            continue;
        }
        let content = Cursor::new(start.clone()).chain(part);
        let entries = match start[..] {
            [0x1f, 0x8b, ..] => entries(flate2::read::MultiGzDecoder::new(content)),
            [0x28, 0xb5, 0x2f, 0xfd] => zstd::Decoder::new(content).and_then(entries),
            _ => entries(content),
        };
        // Other files aren't layers, so this only matters if it's asked for.
        layers.insert(name, entries);
    }

    let manifests: Vec<Manifest> = document(&documents, "manifest.json")?;
    let manifest = manifests.first().ok_or_else(|| missing("manifest"))?;
    let config: Config = document(&documents, &manifest.config)?;
    let with_files = steps_with_files(&config.history, manifest.layers.len())?;
    let mut known = Known::new();
    let mut steps = Vec::new();
    for (name, step) in manifest.layers.iter().zip(with_files) {
        let name = links.get(name).unwrap_or(name);
        match layers.get(name) {
            Some(Ok(entries)) => {
                steps.resize(step, None);
                steps.push(Some(changes(entries, step, &mut known)));
            }
            Some(Err(error)) => return Err(io::Error::new(error.kind(), error.to_string())),
            None => return Err(missing(name)),
        }
    }
    steps.resize(steps.len().max(config.history.len()), None);
    let all = known.into_iter().map(|(path, kept)| StoredFile {
        path,
        is_folder: kept.is_folder,
        size: kept.size,
        step: Some(kept.step),
        change: None,
    });
    Ok(ImageFiles {
        steps,
        all: all.collect(),
    })
}

/// Reads a folder that was copied out of a container. The result is sorted by
/// path.
pub(crate) fn read_folder(folder: impl Read) -> io::Result<Vec<StoredFile>> {
    let mut files = Vec::new();
    // It comes first. Docker puts its name in front of everything, and Podman
    // doesn't.
    let mut root = None;
    for entry in Archive::new(folder).entries()? {
        let entry = entry?;
        let path = clean(&entry.path_bytes());
        let Some(root) = &root else {
            root = Some(path);
            continue;
        };
        let path = path.strip_prefix(root.as_str()).unwrap_or(&path);
        files.push(StoredFile {
            path: path.trim_start_matches('/').to_owned(),
            is_folder: entry.header().entry_type().is_dir(),
            size: entry.size(),
            step: None,
            change: None,
        });
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(files)
}

/// Reads everything in a container. `changes` are the paths that differ from
/// its image, and the deleted ones are added to the others. The result is
/// sorted by path.
pub(crate) fn read_container(
    container: impl Read,
    changes: Vec<(String, FileChangeKind)>,
) -> io::Result<Vec<StoredFile>> {
    let mut changes: HashMap<_, _> = changes
        .into_iter()
        .map(|(path, kind)| (clean(path.as_bytes()), kind))
        .collect();
    let mut files: Vec<_> = entries(container)?
        .into_iter()
        .map(|entry| StoredFile {
            change: changes.remove(&entry.path),
            path: entry.path,
            is_folder: entry.is_folder,
            size: entry.size,
            step: None,
        })
        .collect();
    // The rest is gone. What was only added a moment ago isn't worth telling.
    changes.retain(|_, kind| *kind == FileChangeKind::Deleted);
    files.extend(changes.into_iter().map(|(path, kind)| StoredFile {
        path,
        is_folder: false,
        size: 0,
        step: None,
        change: Some(kind),
    }));
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(files)
}

fn document<T: for<'a> Deserialize<'a>>(
    documents: &HashMap<String, Vec<u8>>,
    name: &str,
) -> io::Result<T> {
    let text = documents.get(name).ok_or_else(|| missing(name))?;
    Ok(serde_json::from_slice(text)?)
}

fn missing(name: &str) -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, format!("{name} is missing"))
}

/// Paths come as `usr/bin`, `./usr/bin`, `/usr/bin` or `usr/bin/`.
fn clean(path: &[u8]) -> String {
    let path = String::from_utf8_lossy(path);
    let path = path.trim_start_matches("./").trim_matches('/');
    if path == "." {
        String::new()
    } else {
        path.to_owned()
    }
}

fn entries(layer: impl Read) -> io::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for entry in Archive::new(layer).entries()? {
        let entry = entry?;
        let path = clean(&entry.path_bytes());
        if !path.is_empty() {
            entries.push(Entry {
                path,
                is_folder: entry.header().entry_type().is_dir(),
                size: entry.size(),
            });
        }
    }
    Ok(entries)
}

/// Compares a layer with the files there were before, and brings those up to
/// date.
fn changes(entries: &[Entry], step: usize, files: &mut Known) -> Vec<FileChange> {
    const DELETED: &str = ".wh.";
    /// The folder doesn't show what it had in earlier layers.
    const EMPTIED: &str = ".wh..wh..opq";
    let split = |path: &str| match path.rsplit_once('/') {
        Some((folder, name)) => (format!("{folder}/"), name.to_owned()),
        None => (String::new(), path.to_owned()),
    };
    let mut changes = Vec::new();
    let mut hidden = BTreeMap::new();
    let mut written = Vec::new();
    for entry in entries {
        let (folder, name) = split(&entry.path);
        if name == EMPTIED {
            hidden.extend(take_below(files, &folder));
        } else if let Some(name) = name.strip_prefix(DELETED) {
            // Others that start like this are for the engine itself.
            if name.starts_with(DELETED) {
                continue;
            }
            let path = format!("{folder}{name}");
            let below = take_below(files, &format!("{path}/"));
            if let Some(kept) = files.remove(&path) {
                hidden.insert(path, kept);
            }
            hidden.extend(below);
        } else {
            written.push(entry);
        }
    }
    for entry in written {
        let before = hidden
            .remove(&entry.path)
            .or_else(|| files.get(&entry.path).copied());
        let was_folder = before.is_some_and(|kept| kept.is_folder);
        if was_folder && entry.is_folder {
            // It's only here because something in it changed.
            files.extend(before.map(|kept| (entry.path.clone(), kept)));
            continue;
        }
        if was_folder {
            hidden.extend(take_below(files, &format!("{}/", entry.path)));
        }
        let kept = Kept {
            is_folder: entry.is_folder,
            size: entry.size,
            step,
        };
        files.insert(entry.path.clone(), kept);
        let kind = if before.is_some() {
            FileChangeKind::Changed
        } else {
            FileChangeKind::Added
        };
        changes.push(FileChange {
            path: entry.path.clone(),
            kind,
            is_folder: entry.is_folder,
            size: entry.size,
        });
    }
    // A deleted folder says enough about what was in it.
    let mut last: Option<String> = None;
    for (path, Kept { is_folder, .. }) in hidden {
        if last.as_ref().is_some_and(|last| path.starts_with(last)) {
            continue;
        }
        last = is_folder.then(|| format!("{path}/"));
        changes.push(FileChange {
            path,
            kind: FileChangeKind::Deleted,
            is_folder,
            size: 0,
        });
    }
    changes
}

/// Removes everything whose path starts like this, except for the start itself.
fn take_below(files: &mut Known, start: &str) -> Vec<(String, Kept)> {
    let after = (Bound::Excluded(start.to_owned()), Bound::Unbounded);
    let paths: Vec<_> = files
        .range(after)
        .take_while(|(path, _)| path.starts_with(start))
        .map(|(path, kept)| (path.clone(), *kept))
        .collect();
    for (path, _) in &paths {
        files.remove(path);
    }
    paths
}

/// Which steps the layers belong to.
fn steps_with_files(history: &[Step], layers: usize) -> io::Result<Vec<usize>> {
    if history.is_empty() {
        return Ok((0..layers).collect());
    }
    let steps = history.iter().enumerate();
    let steps: Vec<_> = steps
        .filter(|(_, step)| !step.empty_layer)
        .map(|(index, _)| index)
        .collect();
    if steps.len() == layers {
        Ok(steps)
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "it doesn't say which step its files belong to",
        ))
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use super::FileChangeKind::{Added, Changed, Deleted};
    use super::*;

    /// Folders end with a slash.
    fn archive<'a>(files: impl IntoIterator<Item = (&'a str, &'a [u8])>) -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        for (path, content) in files {
            let mut header = tar::Header::new_gnu();
            header.set_mode(0o644);
            header.set_size(content.len() as u64);
            if path.ends_with('/') {
                header.set_entry_type(EntryType::Directory);
            }
            builder
                .append_data(&mut header, path, content)
                .expect("append");
        }
        builder.into_inner().expect("finish")
    }

    fn gzip(content: &[u8]) -> Vec<u8> {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        encoder.write_all(content).expect("compress");
        encoder.finish().expect("compress")
    }

    fn found(changes: &[FileChange]) -> Vec<(&str, FileChangeKind, u64)> {
        changes
            .iter()
            .map(|change| (change.path.as_str(), change.kind, change.size))
            .collect()
    }

    const MANIFEST: &[u8] =
        br#"[{"Config":"blobs/c","RepoTags":null,"Layers":["blobs/1","blobs/2","blobs/3"]}]"#;
    const CONFIG: &[u8] = br#"{"history":[{"created_by":"ADD"},{"empty_layer":true},
        {"created_by":"RUN"},{"created_by":"RUN"}]}"#;

    #[test]
    fn every_step_gets_its_files_however_they_are_packed() {
        let first = archive([
            ("./etc/", &b""[..]),
            ("./etc/a", b"1"),
            ("./etc/b", b"22"),
            ("./srv/", b""),
            ("./srv/deep/", b""),
            ("./srv/deep/x", b"3"),
        ]);
        let second = gzip(&archive([
            ("etc/", &b""[..]),
            ("etc/a", b"4444"),
            ("etc/.wh.b", b""),
            (".wh.srv", b""),
            (".wh..wh.plnk/", b""),
            ("new", b"5"),
        ]));
        let third = zstd::encode_all(
            &archive([("etc/.wh..wh..opq", &b""[..]), ("etc/c", b"")])[..],
            1,
        )
        .expect("compress");
        let image = archive([
            ("blobs/1", &first[..]),
            ("blobs/2", &second),
            ("VERSION", b"1.0"),
            ("blobs/3", &third),
            ("blobs/c", CONFIG),
            ("manifest.json", MANIFEST),
        ]);
        let ImageFiles { steps, all } = read(&image[..]).expect("read");
        assert_eq!(steps.len(), 4);
        assert!(steps[1].is_none());
        let step = |index: usize| found(steps[index].as_deref().expect("files"));
        assert_eq!(step(0).len(), 6);
        assert!(step(0).contains(&("etc/b", Added, 2)));
        assert_eq!(
            step(2),
            [
                ("etc/a", Changed, 4),
                ("new", Added, 1),
                ("etc/b", Deleted, 0),
                ("srv", Deleted, 0),
            ]
        );
        assert_eq!(step(3), [("etc/c", Added, 0), ("etc/a", Deleted, 0)]);
        let all: Vec<_> = all
            .iter()
            .map(|file| (file.path.as_str(), file.is_folder, file.size, file.step))
            .collect();
        assert_eq!(
            all,
            [
                ("etc", true, 0, Some(0)),
                ("etc/c", false, 0, Some(3)),
                ("new", false, 1, Some(2))
            ]
        );
    }

    #[test]
    fn a_replaced_folder_is_not_deleted() {
        let mut files = Known::new();
        let entry = |path: &str, is_folder| Entry {
            path: path.to_owned(),
            is_folder,
            size: 0,
        };
        changes(
            &[entry("a", true), entry("a/b", false), entry("ab", false)],
            0,
            &mut files,
        );
        let changes = changes(&[entry(".wh.a", false), entry("a", true)], 1, &mut files);
        assert_eq!(found(&changes), [("a/b", Deleted, 0)]);
        assert_eq!(files.keys().collect::<Vec<_>>(), ["a", "ab"]);
    }

    #[test]
    fn a_folder_is_read_whether_or_not_its_name_is_in_front() {
        let docker = archive([
            ("data/", &b""[..]),
            ("data/data/", b""),
            ("data/data/x", b"123"),
            ("data/a", b"1"),
        ]);
        let mut podman = tar::Builder::new(Vec::new());
        for (path, content) in [("/", ""), ("/data/", ""), ("/data/x", "123"), ("/a", "1")] {
            // The library doesn't write such paths by itself.
            let mut header = tar::Header::new_gnu();
            header.as_old_mut().name[..path.len()].copy_from_slice(path.as_bytes());
            header.set_size(content.len() as u64);
            if path.ends_with('/') {
                header.set_entry_type(EntryType::Directory);
            }
            header.set_cksum();
            podman.append(&header, content.as_bytes()).expect("append");
        }
        for folder in [docker, podman.into_inner().expect("finish")] {
            let files = read_folder(&folder[..]).expect("read");
            let files: Vec<_> = files
                .iter()
                .map(|file| (file.path.as_str(), file.is_folder, file.size))
                .collect();
            assert_eq!(
                files,
                [("a", false, 1), ("data", true, 0), ("data/x", false, 3)]
            );
        }
        assert_eq!(
            read_folder(&archive([("data/", &b""[..])])[..]).expect("read"),
            []
        );
    }

    #[test]
    fn a_container_shows_what_it_changed_and_deleted() {
        let container = archive([
            ("etc/", &b""[..]),
            ("etc/passwd", b"123"),
            ("etc/hosts", b""),
            ("new", b"1"),
        ]);
        let changes = [
            ("/etc", Changed),
            ("/etc/passwd", Changed),
            ("/etc/group", Deleted),
            ("/new", Added),
            // It was there for a moment.
            ("/tmp/x", Added),
        ];
        let changes = changes.map(|(path, kind)| (path.to_owned(), kind));
        let files = read_container(&container[..], changes.into()).expect("read");
        let files: Vec<_> = files
            .iter()
            .map(|file| (file.path.as_str(), file.size, file.change))
            .collect();
        assert_eq!(
            files,
            [
                ("etc", 0, Some(Changed)),
                ("etc/group", 0, Some(Deleted)),
                ("etc/hosts", 0, None),
                ("etc/passwd", 3, Some(Changed)),
                ("new", 1, Some(Added)),
            ]
        );
    }

    #[test]
    fn a_link_in_place_of_a_folder_hides_what_was_in_it() {
        let mut files = Known::new();
        let entry = |path: &str, is_folder| Entry {
            path: path.to_owned(),
            is_folder,
            size: 0,
        };
        let before = [
            entry("lib", true),
            entry("lib/x", false),
            entry("lib64", true),
        ];
        changes(&before, 0, &mut files);
        let changes = changes(&[entry("lib", false)], 1, &mut files);
        assert_eq!(
            found(&changes),
            [("lib", Changed, 0), ("lib/x", Deleted, 0)]
        );
        assert_eq!(files.keys().collect::<Vec<_>>(), ["lib", "lib64"]);
    }

    #[test]
    fn a_damaged_image_is_an_error() {
        let whole = archive([("manifest.json", MANIFEST), ("blobs/c", CONFIG)]);
        let problem = read(&whole[..]).expect_err("the layers are missing");
        assert_eq!(problem.to_string(), "blobs/1 is missing");
        assert!(read(&whole[..700]).is_err());
        assert!(read(&b""[..]).is_err());

        let layer = archive([("a", &b""[..])]);
        let short = br#"[{"Config":"blobs/c","Layers":["blobs/1"]}]"#;
        let image = archive([
            ("manifest.json", &short[..]),
            ("blobs/c", CONFIG),
            ("blobs/1", &layer),
        ]);
        let problem = read(&image[..]).expect_err("there are two more steps");
        assert!(problem.to_string().contains("which step"), "{problem}");
    }

    #[test]
    fn equal_layers_can_be_links() {
        let mut builder = tar::Builder::new(Vec::new());
        let layer = archive([("a", &b"1"[..])]);
        let manifest = br#"[{"Config":"c","Layers":["1/layer.tar","2/layer.tar"]}]"#;
        for (path, content) in [
            ("1/layer.tar", &layer[..]),
            ("c", b"{}"),
            ("manifest.json", manifest),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_size(content.len() as u64);
            builder
                .append_data(&mut header, path, content)
                .expect("append");
        }
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(EntryType::Symlink);
        header.set_size(0);
        builder
            .append_link(&mut header, "2/layer.tar", "../1/layer.tar")
            .expect("append");
        let steps = read(&builder.into_inner().expect("finish")[..])
            .expect("read")
            .steps;
        assert_eq!(steps.len(), 2);
        assert_eq!(
            found(steps[1].as_deref().expect("files")),
            [("a", Changed, 1)]
        );
    }
}
