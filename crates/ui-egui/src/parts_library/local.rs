//! Native adapter for the same library intents used by team hosts.
use super::{Entry, provider};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
    mpsc,
};

pub(super) enum ResultValue {
    Listing(PathBuf, Result<Vec<Entry>, String>),
    Picture(String, Option<crate::ui_kit::PreviewImage>),
    Resolved(provider::Intent),
    Failed(String),
}
struct Reply {
    generation: u64,
    value: ResultValue,
}
pub(super) struct Host {
    generation: u64,
    pending: VecDeque<(PathBuf, provider::Intent)>,
    sender: mpsc::Sender<Reply>,
    receiver: mpsc::Receiver<Reply>,
    running: Arc<AtomicUsize>,
    pub listing: bool,
}
impl Default for Host {
    fn default() -> Self {
        let (sender, receiver) = mpsc::channel();
        Self { generation: 0, pending: VecDeque::new(), sender, receiver, running: Arc::new(AtomicUsize::new(0)), listing: false }
    }
}
impl Host {
    pub fn clear(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.pending.clear();
        self.listing = false;
    }
    pub fn queue(&mut self, root: PathBuf, intent: provider::Intent) {
        if self.pending.len() >= provider::MAX_ITEMS {
            return;
        }
        if matches!(intent, provider::Intent::List { .. }) {
            self.listing = true;
        }
        self.pending.push_back((root, intent));
    }
    pub fn tick(&mut self, ctx: &egui::Context) -> Vec<ResultValue> {
        let mut values = Vec::new();
        while let Ok(reply) = self.receiver.try_recv() {
            if reply.generation == self.generation {
                if matches!(reply.value, ResultValue::Listing(..)) {
                    self.listing = false;
                }
                values.push(reply.value);
            }
        }
        while self.running.load(Ordering::Acquire) < 4 {
            let Some((root, intent)) = self.pending.pop_front() else { break };
            let (sender, running, generation, ctx) = (self.sender.clone(), self.running.clone(), self.generation, ctx.clone());
            running.fetch_add(1, Ordering::AcqRel);
            let failed = self.running.clone();
            if std::thread::Builder::new()
                .name("library provider".into())
                .spawn(move || {
                    let value = execute(&root, intent);
                    let _ = sender.send(Reply { generation, value });
                    running.fetch_sub(1, Ordering::AcqRel);
                    ctx.request_repaint();
                })
                .is_err()
            {
                failed.fetch_sub(1, Ordering::AcqRel);
                self.listing = false;
                values.push(ResultValue::Failed(crate::tr!("library.unavailable").into()));
            }
        }
        values
    }
}
fn contained(root: &Path, path: &Path) -> bool {
    // A library may deliberately contain linked folders. Keep that local-file behavior while refusing parent traversal.
    path.strip_prefix(root).is_ok_and(|relative| !relative.components().any(|component| matches!(component, std::path::Component::ParentDir)))
        && root.is_dir()
        && path.canonicalize().is_ok()
}
fn execute(root: &Path, intent: provider::Intent) -> ResultValue {
    use provider::Intent;
    match intent {
        Intent::List { location, .. } => {
            let dir = PathBuf::from(location.0);
            let result = if contained(root, &dir) { super::list(&dir) } else { Err(crate::tr!("library.unavailable").into()) };
            ResultValue::Listing(dir, result)
        }
        Intent::Thumbnail { locator, .. } => {
            let image = if contained(root, Path::new(&locator)) {
                std::panic::catch_unwind(|| crate::home::part_picture(&locator)).ok().flatten()
            } else {
                None
            };
            ResultValue::Picture(locator, image)
        }
        Intent::Open { ref item, .. } | Intent::Insert { ref item, .. } => {
            if contained(root, Path::new(&item.locator)) && Path::new(&item.locator).is_file() {
                ResultValue::Resolved(intent)
            } else {
                ResultValue::Failed(crate::tr!("library.unavailable").into())
            }
        }
        _ => ResultValue::Failed(crate::tr!("library.unavailable").into()),
    }
}
pub(super) fn item(path: &Path) -> provider::Entry {
    let locator = path.to_string_lossy().into_owned();
    provider::Entry {
        id: provider::ItemId(locator.clone()),
        name: path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
        kind: "file".into(),
        locator,
        modified: None,
        modified_by: None,
        size: None,
        count: None,
        etag: None,
        thumbnail: true,
        can: provider::Capabilities { view: true, download: true, edit: true, ..Default::default() },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_resolution_refuses_paths_outside_the_library_root() {
        let h = crate::scenario::Harness::new();
        let root = h.dir.join("library");
        std::fs::create_dir(&root).unwrap();
        let inside = root.join("part.solidcraft");
        let outside = h.dir.join("other.solidcraft");
        std::fs::write(&inside, b"design").unwrap();
        std::fs::write(&outside, b"design").unwrap();
        assert!(matches!(execute(&root, provider::Intent::Open { item: item(&inside), target_document: 1 }), ResultValue::Resolved(_)));
        assert!(matches!(execute(&root, provider::Intent::Open { item: item(&outside), target_document: 1 }), ResultValue::Failed(_)));
    }
    #[test]
    #[cfg(unix)]
    fn local_libraries_keep_their_existing_linked_folder_behavior() {
        let h = crate::scenario::Harness::new();
        let root = h.dir.join("library");
        let shared = h.dir.join("shared-parts");
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(&shared).unwrap();
        std::fs::write(shared.join("part.solidcraft"), b"design").unwrap();
        std::os::unix::fs::symlink(&shared, root.join("Linked parts")).unwrap();
        let linked = root.join("Linked parts/part.solidcraft");
        assert!(matches!(execute(&root, provider::Intent::Open { item: item(&linked), target_document: 1 }), ResultValue::Resolved(_)));
        assert!(!contained(&root, &root.join("../shared-parts/part.solidcraft")));
    }
    #[test]
    fn late_local_results_cannot_replace_a_new_location() {
        let mut host = Host::default();
        let generation = host.generation;
        host.clear();
        host.sender.send(Reply { generation, value: ResultValue::Listing(PathBuf::from("old"), Ok(Vec::new())) }).unwrap();
        assert!(host.tick(&egui::Context::default()).is_empty());
        for _ in 0..provider::MAX_ITEMS + 5 {
            host.queue(PathBuf::from("root"), provider::Intent::Connect);
        }
        assert_eq!(host.pending.len(), provider::MAX_ITEMS);
        host.clear();
        assert!(host.pending.is_empty());
    }
}
