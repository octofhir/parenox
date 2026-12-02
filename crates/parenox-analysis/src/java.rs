//! Lazy bytecode lookup shared by the checks and queries of one session.
use std::collections::HashMap;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use parenox_classpath::{JavaClasspath, JavaFields, JavaOverloads, JavaSurface};

const MAX_INDEXED_CLASSES: usize = 256;
const MAX_MISSING_CLASSES: usize = 64;

#[derive(Default)]
pub(crate) struct JavaAnalysis {
    paths: Vec<PathBuf>,
    stamps: Vec<ClasspathStamp>,
    state: Mutex<JavaIndex>,
}

#[derive(PartialEq, Eq)]
enum ClasspathStamp {
    Unavailable,
    Directory,
    Archive {
        len: u64,
        modified: Option<SystemTime>,
        #[cfg(unix)]
        identity: (u64, u64),
        #[cfg(unix)]
        changed: (i64, i64),
        #[cfg(not(unix))]
        created: Option<SystemTime>,
    },
}

impl ClasspathStamp {
    fn read(path: &Path) -> Self {
        let Ok(metadata) = path.metadata() else {
            return Self::Unavailable;
        };
        if metadata.is_dir() {
            return Self::Directory;
        }
        if !metadata.is_file() {
            return Self::Unavailable;
        }
        Self::Archive {
            len: metadata.len(),
            modified: metadata.modified().ok(),
            // A rebuild can replace an archive without changing its size or
            // modification time. On Unix we also track replacement and writes.
            #[cfg(unix)]
            identity: (metadata.dev(), metadata.ino()),
            #[cfg(unix)]
            changed: (metadata.ctime(), metadata.ctime_nsec()),
            #[cfg(not(unix))]
            created: metadata.created().ok(),
        }
    }
}

#[derive(Default)]
struct JavaIndex {
    classpath: JavaClasspath,
    instances: ClassView<JavaSurface>,
    statics: ClassView<JavaSurface>,
    constructors: ClassView<JavaOverloads>,
    instance_fields: ClassView<JavaFields>,
    static_fields: ClassView<JavaFields>,
}

struct ClassView<T> {
    indexed: ClockCache<Arc<T>, MAX_INDEXED_CLASSES>,
    missing: ClockCache<(), MAX_MISSING_CLASSES>,
}

impl<T> Default for ClassView<T> {
    fn default() -> Self {
        Self {
            indexed: ClockCache::default(),
            missing: ClockCache::default(),
        }
    }
}

impl<T> ClassView<T> {
    fn get_or_load(&mut self, class: &str, load: impl FnOnce() -> Option<T>) -> Option<Arc<T>> {
        if let Some(value) = self.indexed.get(class) {
            return Some(Arc::clone(value));
        }
        if self.missing.get(class).is_some() {
            return None;
        }
        if let Some(value) = load().map(Arc::new) {
            self.indexed.insert(class, value.clone());
            Some(value)
        } else {
            // Lookups of unavailable classes never displace parsed metadata.
            self.missing.insert(class, ());
            None
        }
    }
}

struct ClockCache<T, const CAPACITY: usize> {
    positions: HashMap<Arc<str>, usize>,
    entries: Vec<ClockEntry<T>>,
    next: usize,
}

struct ClockEntry<T> {
    class: Arc<str>,
    value: T,
    recently_used: bool,
}

impl<T, const CAPACITY: usize> Default for ClockCache<T, CAPACITY> {
    fn default() -> Self {
        Self {
            positions: HashMap::new(),
            entries: Vec::new(),
            next: 0,
        }
    }
}

impl<T, const CAPACITY: usize> ClockCache<T, CAPACITY> {
    fn get(&mut self, class: &str) -> Option<&T> {
        let entry = &mut self.entries[*self.positions.get(class)?];
        entry.recently_used = true;
        Some(&entry.value)
    }

    fn insert(&mut self, class: &str, value: T) {
        let class: Arc<str> = class.into();
        let entry = ClockEntry {
            class: class.clone(),
            value,
            // A one-off lookup should not have priority over a cache hit.
            recently_used: false,
        };
        let position = if self.entries.len() < CAPACITY {
            let position = self.entries.len();
            self.entries.push(entry);
            position
        } else {
            // Second-chance eviction keeps hits O(1) without moving keys or
            // scanning the whole cache for the least recent timestamp.
            loop {
                let position = self.next;
                self.next = (self.next + 1) % CAPACITY;
                let victim = &mut self.entries[position];
                if std::mem::take(&mut victim.recently_used) {
                    continue;
                }
                self.positions.remove(&victim.class);
                *victim = entry;
                break position;
            }
        };
        self.positions.insert(class, position);
    }
}

impl JavaAnalysis {
    pub(crate) fn refreshed(&self, paths: Vec<PathBuf>, refresh_directories: bool) -> Option<Self> {
        let stamps: Vec<_> = paths
            .iter()
            .map(|path| ClasspathStamp::read(path))
            .collect();
        if self.paths == paths
            && self.stamps == stamps
            && (!refresh_directories || !stamps.contains(&ClasspathStamp::Directory))
        {
            return None;
        }
        Some(Self {
            state: Mutex::new(JavaIndex {
                classpath: JavaClasspath::new(paths.clone()),
                ..JavaIndex::default()
            }),
            paths,
            stamps,
        })
    }

    pub(crate) fn surface(&self, class: &str, instance: bool) -> Option<Arc<JavaSurface>> {
        let mut index = self.state.lock().unwrap();
        let JavaIndex {
            classpath,
            instances,
            statics,
            ..
        } = &mut *index;
        let view = if instance { instances } else { statics };
        view.get_or_load(class, || classpath.method_surface(class, instance))
    }

    pub(crate) fn constructors(&self, class: &str) -> Option<Arc<JavaOverloads>> {
        let mut index = self.state.lock().unwrap();
        let JavaIndex {
            classpath,
            constructors,
            ..
        } = &mut *index;
        constructors.get_or_load(class, || classpath.constructors(class))
    }

    pub(crate) fn fields(&self, class: &str, instance: bool) -> Option<Arc<JavaFields>> {
        let mut index = self.state.lock().unwrap();
        let JavaIndex {
            classpath,
            instance_fields,
            static_fields,
            ..
        } = &mut *index;
        let view = if instance {
            instance_fields
        } else {
            static_fields
        };
        view.get_or_load(class, || classpath.fields(class, instance))
    }
}
