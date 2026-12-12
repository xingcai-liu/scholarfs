use crate::config::LibraryPaths;
use crate::store::{RecentWrites, is_recent_internal_write};
use notify_debouncer_mini::notify::{RecommendedWatcher, RecursiveMode};
use notify_debouncer_mini::{DebounceEventResult, Debouncer, new_debouncer};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

/// 监听窗口：合并 300ms 内的多次文件事件，避免智能体连续写入时反复刷新界面
const DEBOUNCE: Duration = Duration::from_millis(300);

/// 一次磁盘变化影响的数据域
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LibraryChange {
    pub items: bool,
    pub groups: bool,
}

impl LibraryChange {
    pub fn all() -> Self {
        Self {
            items: true,
            groups: true,
        }
    }

    pub fn is_empty(&self) -> bool {
        !self.items && !self.groups
    }

    pub fn merge(&mut self, other: LibraryChange) {
        self.items |= other.items;
        self.groups |= other.groups;
    }
}

/// 后台监听 items/、groups/、subjects/：外部智能体直接改 JSON 时通知 UI 重新加载
pub struct LibraryWatcher {
    _debouncer: Debouncer<RecommendedWatcher>,
    receiver: Receiver<LibraryChange>,
}

impl LibraryWatcher {
    pub fn start(paths: &LibraryPaths, recent_writes: RecentWrites) -> anyhow::Result<Self> {
        let (sender, receiver) = channel();
        let debouncer = start_debouncer(paths, recent_writes, sender)?;
        Ok(Self {
            _debouncer: debouncer,
            receiver,
        })
    }

    /// 取出自上次调用以来累积的变化（无变化返回 None）
    pub fn poll(&self) -> Option<LibraryChange> {
        let mut merged = LibraryChange::default();
        let mut any = false;
        while let Ok(change) = self.receiver.try_recv() {
            merged.merge(change);
            any = true;
        }
        any.then_some(merged)
    }
}

fn start_debouncer(
    paths: &LibraryPaths,
    recent_writes: RecentWrites,
    sender: Sender<LibraryChange>,
) -> anyhow::Result<Debouncer<RecommendedWatcher>> {
    let items_dir = paths.items.clone();
    let groups_dir = paths.groups.clone();
    let subjects_dir = paths.subjects.clone();

    let mut debouncer = new_debouncer(DEBOUNCE, move |result: DebounceEventResult| {
        let change = match result {
            Ok(events) => {
                let mut change = LibraryChange::default();
                for event in events {
                    change.merge(classify_path(
                        &event.path,
                        &items_dir,
                        &groups_dir,
                        &subjects_dir,
                        &recent_writes,
                    ));
                }
                change
            }
            // 监听出错时保守地要求全量刷新
            Err(_) => LibraryChange::all(),
        };
        if !change.is_empty() {
            let _ = sender.send(change);
        }
    })?;

    for dir in [&paths.items, &paths.groups, &paths.subjects] {
        if dir.exists() {
            debouncer.watcher().watch(dir, RecursiveMode::Recursive)?;
        }
    }
    Ok(debouncer)
}

/// 根据事件路径判断影响条目还是分组；原子写入的临时文件与本进程刚写入的文件忽略
pub fn classify_path(
    path: &Path,
    items_dir: &Path,
    groups_dir: &Path,
    subjects_dir: &Path,
    recent_writes: &RecentWrites,
) -> LibraryChange {
    if is_atomic_temp(path) || is_recent_internal_write(path, recent_writes) {
        return LibraryChange::default();
    }
    // notify 在 Windows 上始终上报绝对路径，而库根目录可能是相对路径（如 ./MyScholarLibrary），
    // 统一转成绝对路径后再做前缀比较。
    let path = absolute_path(path);
    let items_dir = absolute_path(items_dir);
    let groups_dir = absolute_path(groups_dir);
    let subjects_dir = absolute_path(subjects_dir);

    let mut change = LibraryChange::default();
    if path.starts_with(items_dir) {
        change.items = true;
    }
    if path.starts_with(groups_dir) || path.starts_with(subjects_dir) {
        change.groups = true;
    }
    change
}

fn absolute_path(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    }
}

fn is_atomic_temp(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.contains(".tmp."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_library_paths() {
        let root = Path::new("lib");
        let items = root.join("items");
        let groups = root.join("groups");
        let subjects = root.join("subjects");
        let recent = RecentWrites::default();

        let item_change = classify_path(
            &items.join("itm_1.json"),
            &items,
            &groups,
            &subjects,
            &recent,
        );
        assert_eq!(
            item_change,
            LibraryChange {
                items: true,
                groups: false
            }
        );

        let subject_change = classify_path(
            &subjects.join("sub_1.json"),
            &items,
            &groups,
            &subjects,
            &recent,
        );
        assert_eq!(
            subject_change,
            LibraryChange {
                items: false,
                groups: true
            }
        );

        let temp_change = classify_path(
            &items.join("itm_1.tmp.01ABC"),
            &items,
            &groups,
            &subjects,
            &recent,
        );
        assert!(temp_change.is_empty());
    }

    #[test]
    fn ignores_recent_internal_writes() {
        let dir = tempfile::tempdir().unwrap();
        let (paths, _) = crate::config::LibraryPaths::ensure_initialized(dir.path()).unwrap();
        let mut store = crate::store::LibraryStore::open(dir.path()).unwrap();
        let item = crate::models::Item::new("自身写入", crate::models::ItemType::Other);
        let id = item.id.clone();
        store.upsert_item(item).unwrap();

        let recent = store.recent_writes.clone();
        let item_path = paths.items.join(format!("{id}.json"));
        let change = classify_path(&item_path, &paths.items, &paths.groups, &paths.subjects, &recent);
        assert!(change.is_empty());

        std::thread::sleep(std::time::Duration::from_millis(10));
        let other_path = paths.items.join("itm_external.json");
        let change = classify_path(&other_path, &paths.items, &paths.groups, &paths.subjects, &recent);
        assert!(change.items);
    }

    #[test]
    fn detects_external_json_writes() {
        let dir = tempfile::tempdir().unwrap();
        let (paths, _) = crate::config::LibraryPaths::ensure_initialized(dir.path()).unwrap();
        let watcher = LibraryWatcher::start(&paths, RecentWrites::default()).unwrap();

        std::fs::write(paths.items.join("itm_external.json"), "{}").unwrap();

        let mut detected = None;
        for _ in 0..50 {
            if let Some(change) = watcher.poll() {
                detected = Some(change);
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let change = detected.expect("watcher 应在 5 秒内检测到 items/ 变化");
        assert!(change.items);
    }
}
