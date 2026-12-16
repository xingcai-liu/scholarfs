use crate::citation::{
    self, CitationFormat, CitationStyle, CitationStylesFile, CustomCitationStyle,
};
use crate::config::{LibraryConfig, LibraryPaths};
use crate::models::{Attachment, Group, GroupKind, Item, Publication, ReadStatus, StorageMode};
use crate::tags::{self, TagBucket, TagIndex, TagSummary};
use chrono::Utc;
use rayon::prelude::*;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// 本进程最近写入的文件路径 -> 写入时间。
/// 文件监听器用它过滤自身写入，避免每次保存都触发全库重载。
pub type RecentWrites = Arc<Mutex<HashMap<PathBuf, Instant>>>;

/// 自写入记录保留时长：覆盖 notify 防抖与事件排队延迟
const RECENT_WRITE_TTL: Duration = Duration::from_secs(10);

/// 待转存到本地 storage/<item_id>/ 的链接附件
#[derive(Debug, Clone)]
pub struct LocalizationJob {
    pub item_id: String,
    pub attachment_id: String,
    pub source: PathBuf,
}

/// 单个附件的转存结果
#[derive(Debug, Clone)]
pub struct LocalizationResult {
    pub item_id: String,
    pub attachment_id: String,
    pub filename: String,
    pub path: String,
    pub error: Option<String>,
}

/// 批量转存汇总
#[derive(Debug, Default)]
pub struct LocalizationSummary {
    pub localized: usize,
    pub failed: usize,
    pub errors: Vec<String>,
}

/// 条目合并汇总
#[derive(Debug, Default)]
pub struct MergeSummary {
    pub merged: usize,
}

impl LocalizationSummary {
    pub fn status_text(&self) -> String {
        let mut text = format!("附件转存完成：成功 {} 个", self.localized);
        if self.failed > 0 {
            text.push_str(&format!("，失败 {} 个", self.failed));
            if let Some(error) = self.errors.first() {
                text.push_str(&format!("（{error}）"));
            }
        }
        text
    }
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("条目不存在: {0}")]
    ItemNotFound(String),
    #[error("分组不存在: {0}")]
    GroupNotFound(String),
    #[error("附件不存在: {0}")]
    AttachmentNotFound(String),
    #[error("配置无效：{0}")]
    InvalidConfig(String),
    #[error("无法使用附件目录「{path}」：{source}")]
    StorageDirectory {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("IO 错误: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON 序列化错误: {0}")]
    Json(#[from] serde_json::Error),
}

pub struct LibraryStore {
    pub paths: LibraryPaths,
    pub config: LibraryConfig,
    pub items: HashMap<String, Item>,
    pub groups: HashMap<String, Group>,
    /// 反向索引：item_id -> 所属 group_id 集合
    pub item_to_groups: HashMap<String, HashSet<String>>,
    /// 内存标签反查表：归一化标签 -> 条目 ID 集合（关键词自动作为标签）
    pub tags: BTreeMap<String, TagBucket>,
    /// SQLite 标签索引；打开失败时为 None，仅影响外部按标签检索
    tag_index: Option<TagIndex>,
    /// 标签发生变化、待写入索引库的条目 ID，合并成一次事务提交
    dirty_tag_items: HashSet<String>,
    /// 内置 + 自定义引文格式，顺序即设置下拉框顺序
    pub citation_styles: Vec<CitationStyle>,
    /// citation_styles.json 解析失败时的提示
    citation_styles_error: Option<String>,
    /// 本进程写入的文件，供文件监听器过滤自身事件
    pub recent_writes: RecentWrites,
}

/// 把内置格式与自定义格式拼成设置下拉框使用的完整列表
fn build_citation_styles(custom: &[CustomCitationStyle]) -> Vec<CitationStyle> {
    citation::builtin_styles()
        .into_iter()
        .chain(custom.iter().cloned().map(CitationStyle::custom))
        .collect()
}

impl LibraryStore {
    pub fn open(root: impl AsRef<Path>) -> anyhow::Result<Self> {
        let (paths, config) = LibraryPaths::ensure_initialized(root)?;
        let items_vec = load_json_dir::<Item>(&paths.items)?;
        let mut groups_vec = load_json_dir::<Group>(&paths.groups)?;
        groups_vec.extend(load_json_dir::<Group>(&paths.subjects)?);

        let mut items = HashMap::with_capacity(items_vec.len());
        for item in items_vec {
            items.insert(item.id.clone(), item);
        }

        let mut groups = HashMap::with_capacity(groups_vec.len());
        let mut item_to_groups: HashMap<String, HashSet<String>> = HashMap::new();
        for group in groups_vec {
            for item_id in &group.item_ids {
                item_to_groups
                    .entry(item_id.clone())
                    .or_default()
                    .insert(group.id.clone());
            }
            groups.insert(group.id.clone(), group);
        }

        // 内存标签表按条目重建，保证外部直接改 JSON 后标签与索引一致
        let mut tags: BTreeMap<String, TagBucket> = BTreeMap::new();
        for item in items.values() {
            tags::insert_item(&mut tags, item);
        }

        // 自定义引文格式解析失败不应阻止文献库打开，设置面板会展示错误
        let (custom_citation_styles, citation_styles_error) =
            match citation::load_custom_styles(&paths.citation_styles_file) {
                Ok(styles) => (styles, None),
                Err(err) => {
                    eprintln!("加载自定义引文格式失败: {err:#}");
                    (Vec::new(), Some(format!("{err:#}")))
                }
            };
        let citation_styles = build_citation_styles(&custom_citation_styles);

        let mut store = Self {
            paths,
            config,
            items,
            groups,
            item_to_groups,
            tags,
            tag_index: None,
            dirty_tag_items: HashSet::new(),
            citation_styles,
            citation_styles_error,
            recent_writes: Arc::new(Mutex::new(HashMap::new())),
        };
        store.rebuild_tag_index();
        Ok(store)
    }

    /// 内置与自定义引文格式，顺序即设置下拉框顺序
    pub fn citation_styles(&self) -> &[CitationStyle] {
        &self.citation_styles
    }

    /// citation_styles.json 解析失败时的提示
    pub fn citation_styles_error(&self) -> Option<&str> {
        self.citation_styles_error.as_deref()
    }

    pub fn citation_style(&self, key: &str) -> Option<&CitationStyle> {
        let key = key.trim();
        self.citation_styles
            .iter()
            .find(|style| style.key.eq_ignore_ascii_case(key))
    }

    /// 当前配置的默认格式；配置键失效时回落到 APA
    pub fn default_citation_style(&self) -> CitationStyle {
        self.citation_style(&self.config.default_citation_format)
            .cloned()
            .unwrap_or_else(|| CitationStyle::builtin(CitationFormat::Apa))
    }

    /// 首次打开自定义样式文件时写入一个可直接修改的示例
    pub fn ensure_citation_styles_file(&self) -> Result<PathBuf, StoreError> {
        let path = self.paths.citation_styles_file.clone();
        if path.exists() {
            return Ok(path);
        }
        let sample = CitationStylesFile {
            styles: vec![CustomCitationStyle {
                key: "custom_example".to_string(),
                label: "自定义示例".to_string(),
                file_extension: "txt".to_string(),
                file_label: "纯文本引文".to_string(),
                template: "[{index}] {authors_last_first}. \"{title}\", {venue}, \
                           {year}, {volume}({issue}): {pages}. DOI: {doi}"
                    .to_string(),
                in_text_template: "[{index}]".to_string(),
            }],
        };
        write_json_atomic(&path, &sample)?;
        self.track_write(&path);
        Ok(path)
    }

    /// 重新读取 citation_styles.json；失败时保留上一次可用列表
    pub fn reload_citation_styles(&mut self) -> anyhow::Result<()> {
        match citation::load_custom_styles(&self.paths.citation_styles_file) {
            Ok(custom) => {
                self.citation_styles = build_citation_styles(&custom);
                self.citation_styles_error = None;
                Ok(())
            }
            Err(err) => {
                self.citation_styles_error = Some(format!("{err:#}"));
                Err(err)
            }
        }
    }

    /// 清空并整体重建标签索引库；失败时只影响外部按标签检索
    fn rebuild_tag_index(&mut self) {
        let index = match TagIndex::open(&self.paths) {
            Ok(index) => index,
            Err(err) => {
                eprintln!("打开标签索引失败，外部按标签检索不可用: {err}");
                return;
            }
        };
        let mut index = index;
        if let Err(err) = index.rebuild(self.items.values()) {
            eprintln!("重建标签索引失败: {err}");
            return;
        }
        self.tag_index = Some(index);
        self.dirty_tag_items.clear();
    }

    /// 把变更过的条目标签写入索引库；无变更时不做任何 IO
    pub fn flush_tag_index(&mut self) {
        if self.dirty_tag_items.is_empty() {
            return;
        }
        let Some(index) = self.tag_index.as_mut() else {
            self.dirty_tag_items.clear();
            return;
        };
        let dirty = std::mem::take(&mut self.dirty_tag_items);
        let removed: Vec<String> = dirty
            .iter()
            .filter(|item_id| !self.items.contains_key(*item_id))
            .cloned()
            .collect();
        let changed: Vec<Item> = dirty
            .iter()
            .filter_map(|item_id| self.items.get(item_id).cloned())
            .collect();
        if let Err(err) = index.sync(changed.iter(), &removed) {
            eprintln!("写入标签索引失败: {err}");
            // 保留脏标记，下次保存时再试
            self.dirty_tag_items = dirty;
        }
    }

    /// 左栏标签列表：按条目数倒序，同数量按名称排序
    pub fn tag_summary(&self) -> Vec<TagSummary> {
        let mut summary: Vec<TagSummary> = self
            .tags
            .iter()
            .map(|(key, bucket)| TagSummary {
                key: key.clone(),
                display: bucket.display.clone(),
                count: bucket.item_ids.len(),
            })
            .collect();
        summary.sort_by(|left, right| {
            right
                .count
                .cmp(&left.count)
                .then_with(|| left.display.to_lowercase().cmp(&right.display.to_lowercase()))
        });
        summary
    }

    pub fn upsert_item(&mut self, mut item: Item) -> Result<(), StoreError> {
        item.updated_at = Utc::now();
        let path = self.paths.items.join(format!("{}.json", item.id));
        write_json_atomic(&path, &item)?;
        self.track_write(&path);
        let item_id = item.id.clone();
        let old = self.items.insert(item_id.clone(), item.clone());
        // 只有标签集合真正变化时才更新内存表与索引库
        if old
            .as_ref()
            .map_or(true, |old| tags::effective_tags(old) != tags::effective_tags(&item))
        {
            tags::remove_item(&mut self.tags, &item_id);
            tags::insert_item(&mut self.tags, &item);
            self.dirty_tag_items.insert(item_id);
        }
        Ok(())
    }

    pub fn delete_item(&mut self, item_id: &str) -> Result<(), StoreError> {
        let item = self
            .items
            .remove(item_id)
            .ok_or_else(|| StoreError::ItemNotFound(item_id.to_string()))?;
        tags::remove_item(&mut self.tags, item_id);
        self.dirty_tag_items.insert(item_id.to_string());
        let path = self.paths.items.join(format!("{item_id}.json"));
        if path.exists() {
            fs::remove_file(&path)?;
            self.track_write(&path);
        }
        // 同步清理所有分组中的该条目 ID
        if let Some(group_ids) = self.item_to_groups.remove(item_id) {
            let paths = self.paths.clone();
            for gid in group_ids {
                if let Some(group) = self.groups.get_mut(&gid) {
                    group.item_ids.retain(|id| id != item_id);
                    group.updated_at = Utc::now();
                    let gpath = group_path(&paths, group);
                    write_json_atomic(&gpath, group)?;
                    self.recent_writes
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .insert(normalize_write_path(&gpath), Instant::now());
                }
            }
        }
        // 同步清理该条目的托管附件与全文缓存，外部链接的附件指向用户自有文件，不动
        self.remove_item_files(&item);
        Ok(())
    }

    /// 切换存储目录后，同名目录可能属于其他库，只清理本条目记录的托管文件。
    fn remove_item_files(&self, item: &Item) {
        for attachment in &item.attachments {
            if let Some(path) = self.managed_file_in_storage(&item.id, attachment)
                && path.is_file()
                && let Err(err) = fs::remove_file(&path)
            {
                eprintln!("清理托管附件失败，path={path:?} error={err}");
            }
        }
        let storage_dir = self.paths.storage.join(&item.id);
        if let Err(err) = fs::remove_dir(&storage_dir)
            && !matches!(
                err.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::DirectoryNotEmpty
            )
        {
            eprintln!("清理附件目录失败，path={storage_dir:?} error={err}");
        }
        let extracted = self.paths.cache_extracted.join(format!("{}.md", item.id));
        if extracted.exists() {
            let _ = fs::remove_file(&extracted);
        }
    }

    pub fn upsert_group(&mut self, mut group: Group) -> Result<(), StoreError> {
        group.updated_at = Utc::now();
        let path = group_path(&self.paths, &group);
        write_json_atomic(&path, &group)?;
        self.track_write(&path);

        // 分组可能被重命名或成员被整体替换，先清空旧的反向索引再重建
        for memberships in self.item_to_groups.values_mut() {
            memberships.remove(&group.id);
        }
        for item_id in &group.item_ids {
            self.item_to_groups
                .entry(item_id.clone())
                .or_default()
                .insert(group.id.clone());
        }
        self.groups.insert(group.id.clone(), group);
        Ok(())
    }

    pub fn add_item_to_group(&mut self, group_id: &str, item_id: &str) -> Result<(), StoreError> {
        if !self.items.contains_key(item_id) {
            return Err(StoreError::ItemNotFound(item_id.to_string()));
        }
        let group = self
            .groups
            .get(group_id)
            .ok_or_else(|| StoreError::GroupNotFound(group_id.to_string()))?;

        if !group.item_ids.iter().any(|id| id == item_id) {
            let mut group = group.clone();
            group.item_ids.push(item_id.to_string());
            group.updated_at = Utc::now();
            let path = group_path(&self.paths, &group);
            write_json_atomic(&path, &group)?;
            self.groups.insert(group_id.to_string(), group);
            self.track_write(&path);
            self.item_to_groups
                .entry(item_id.to_string())
                .or_default()
                .insert(group_id.to_string());
        }
        Ok(())
    }

    /// 批量把条目加入分组，整批只落盘一次，返回实际新增数量。
    pub fn add_items_to_group(
        &mut self,
        group_id: &str,
        item_ids: &[String],
    ) -> Result<usize, StoreError> {
        let (path, added_ids) = {
            let group = self
                .groups
                .get_mut(group_id)
                .ok_or_else(|| StoreError::GroupNotFound(group_id.to_string()))?;

            let mut added_ids = Vec::new();
            for item_id in item_ids {
                if !self.items.contains_key(item_id) {
                    continue;
                }
                if group.item_ids.iter().any(|id| id == item_id) {
                    continue;
                }
                group.item_ids.push(item_id.clone());
                added_ids.push(item_id.clone());
            }

            if added_ids.is_empty() {
                return Ok(0);
            }
            group.updated_at = Utc::now();
            (group_path(&self.paths, group), added_ids)
        };

        write_json_atomic(&path, &self.groups[group_id])?;
        self.track_write(&path);
        let added_count = added_ids.len();
        for item_id in added_ids {
            self.item_to_groups
                .entry(item_id)
                .or_default()
                .insert(group_id.to_string());
        }
        Ok(added_count)
    }

    /// 删除分组，并把其直接子分组上移到被删分组的父级，避免子树从界面上消失。
    pub fn delete_group(&mut self, group_id: &str) -> Result<(), StoreError> {
        let group = self
            .groups
            .get(group_id)
            .cloned()
            .ok_or_else(|| StoreError::GroupNotFound(group_id.to_string()))?;

        let child_ids: Vec<String> = self
            .groups
            .values()
            .filter(|g| g.parent_id.as_deref() == Some(group_id))
            .map(|g| g.id.clone())
            .collect();
        for child_id in child_ids {
            let (path, child) = {
                let child = self
                    .groups
                    .get_mut(&child_id)
                    .expect("child group exists in groups map");
                child.parent_id = group.parent_id.clone();
                child.updated_at = Utc::now();
                (group_path(&self.paths, child), child.clone())
            };
            write_json_atomic(&path, &child)?;
            self.track_write(&path);
        }

        for item_id in &group.item_ids {
            if let Some(memberships) = self.item_to_groups.get_mut(item_id) {
                memberships.remove(group_id);
            }
        }

        let path = group_path(&self.paths, &group);
        if path.exists() {
            fs::remove_file(&path)?;
            self.track_write(&path);
        }
        self.groups.remove(group_id);
        Ok(())
    }

    /// 将本地 PDF/数据文件集中复制到 storage/<item_id>/ 并绑定到条目
    pub fn attach_managed_file(
        &mut self,
        item_id: &str,
        source_file: &Path,
        role: &str,
        mime_type: &str,
    ) -> Result<Attachment, StoreError> {
        if !self.items.contains_key(item_id) {
            return Err(StoreError::ItemNotFound(item_id.to_string()));
        }
        let filename = source_file
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("attachment.bin")
            .to_string();

        let item_storage_dir = self.paths.storage.join(item_id);
        fs::create_dir_all(&item_storage_dir)?;
        let dest = unique_destination(&item_storage_dir, &filename);
        fs::copy(source_file, &dest)?;

        // 库内文件记录相对库根目录的路径；外部 storage_root 时记录绝对路径
        let attachment = Attachment {
            id: format!("att_{}", ulid::Ulid::new()),
            role: role.to_string(),
            filename: dest
                .file_name()
                .expect("unique_destination 必须返回文件路径")
                .to_string_lossy()
                .into_owned(),
            storage_mode: StorageMode::Managed,
            path: attachment_path_value(&self.paths.root, &dest),
            mime_type: mime_type.to_string(),
            extracted_text_path: None,
        };

        let mut item = self
            .items
            .get(item_id)
            .cloned()
            .ok_or_else(|| StoreError::ItemNotFound(item_id.to_string()))?;
        item.attachments.push(attachment.clone());
        self.upsert_item(item)?;
        Ok(attachment)
    }

    /// 把外部文件以「链接」方式绑定到条目：不复制文件，只记录绝对路径。
    /// 适合批量迁移 Zotero 这类附件体积很大的场景，避免长时间占用磁盘与界面线程。
    pub fn attach_linked_file(
        &mut self,
        item_id: &str,
        source_file: &Path,
        role: &str,
        mime_type: &str,
    ) -> Result<Attachment, StoreError> {
        if !self.items.contains_key(item_id) {
            return Err(StoreError::ItemNotFound(item_id.to_string()));
        }
        let filename = source_file
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("attachment.bin")
            .to_string();
        let absolute = normalize_write_path(source_file);
        let attachment = Attachment {
            id: format!("att_{}", ulid::Ulid::new()),
            role: role.to_string(),
            filename,
            storage_mode: StorageMode::Linked,
            path: absolute.to_string_lossy().to_string(),
            mime_type: mime_type.to_string(),
            extracted_text_path: None,
        };

        let mut item = self
            .items
            .get(item_id)
            .cloned()
            .ok_or_else(|| StoreError::ItemNotFound(item_id.to_string()))?;
        item.attachments.push(attachment.clone());
        self.upsert_item(item)?;
        Ok(attachment)
    }

    /// PDF 文本抽取完成后，把缓存文件路径写回附件的 extracted_text_path
    pub fn set_attachment_text_path(
        &mut self,
        item_id: &str,
        attachment_id: &str,
        extracted_text_path: &str,
    ) -> Result<(), StoreError> {
        let mut item = self
            .items
            .get(item_id)
            .cloned()
            .ok_or_else(|| StoreError::ItemNotFound(item_id.to_string()))?;
        let attachment = item
            .attachments
            .iter_mut()
            .find(|a| a.id == attachment_id)
            .ok_or_else(|| StoreError::AttachmentNotFound(attachment_id.to_string()))?;
        attachment.extracted_text_path = Some(extracted_text_path.to_string());
        self.upsert_item(item)
    }

    /// 移除条目上的一个附件；托管在 storage/<item_id>/ 的文件一并删除，外链文件只解除引用
    pub fn delete_attachment(
        &mut self,
        item_id: &str,
        attachment_id: &str,
    ) -> Result<(), StoreError> {
        let mut item = self
            .items
            .get(item_id)
            .cloned()
            .ok_or_else(|| StoreError::ItemNotFound(item_id.to_string()))?;
        let position = item
            .attachments
            .iter()
            .position(|attachment| attachment.id == attachment_id)
            .ok_or_else(|| StoreError::AttachmentNotFound(attachment_id.to_string()))?;
        let attachment = item.attachments.remove(position);
        self.upsert_item(item)?;

        if let Some(path) = self.managed_file_in_storage(item_id, &attachment)
            && path.is_file()
        {
            fs::remove_file(path)?;
        }
        Ok(())
    }

    /// 只允许清理当前目录中的托管文件，旧目录与外链文件仅解除引用。
    pub fn managed_file_in_storage(
        &self,
        item_id: &str,
        attachment: &Attachment,
    ) -> Option<PathBuf> {
        let path = self.resolve_attachment_path(attachment);
        (attachment.storage_mode == StorageMode::Managed
            && path.parent() == Some(self.paths.storage.join(item_id).as_path()))
        .then_some(path)
    }

    /// 先准备新目录并原子写入配置，成功后再切换。已有附件仍按各自记录的路径读取。
    pub fn save_config(&mut self, mut config: LibraryConfig) -> Result<(), StoreError> {
        if config.library_name.trim().is_empty() {
            return Err(StoreError::InvalidConfig("请填写文献库名称".into()));
        }
        let path = &config.storage_root;
        if path.to_string_lossy().trim().is_empty() {
            return Err(StoreError::InvalidConfig("请填写附件存储目录".into()));
        }
        if !path.is_absolute()
            && (path.has_root() || matches!(path.components().next(), Some(Component::Prefix(_))))
        {
            return Err(StoreError::InvalidConfig(
                "附件目录请使用库内相对路径或完整的绝对路径".into(),
            ));
        }
        config.default_citation_format = config.default_citation_format.trim().to_lowercase();
        if !self
            .citation_styles
            .iter()
            .any(|style| style.key == config.default_citation_format)
        {
            return Err(StoreError::InvalidConfig(format!(
                "不支持的引文格式「{}」",
                config.default_citation_format
            )));
        }
        let storage = self.paths.root.join(path);
        let directory_error = |source| StoreError::StorageDirectory {
            path: storage.clone(),
            source,
        };
        fs::create_dir_all(&storage).map_err(directory_error)?;
        if storage != self.paths.storage {
            // 已有目录也可能只读，切换前确认可以创建和清理文件。
            let probe = storage.join(format!(".scholarfs-{}", ulid::Ulid::new()));
            drop(fs::File::create_new(&probe).map_err(directory_error)?);
            fs::remove_file(probe).map_err(directory_error)?;
        }
        write_json_atomic(&self.paths.config_file, &config)?;
        self.paths.storage = storage;
        self.config = config;
        Ok(())
    }

    /// 更新默认引文格式并写入 config.json
    pub fn set_default_citation_style(&mut self, key: &str) -> Result<(), StoreError> {
        self.save_config(LibraryConfig {
            default_citation_format: key.trim().to_string(),
            ..self.config.clone()
        })
    }

    /// 把附件中记录的路径解析成磁盘绝对路径：库内托管为相对库根目录，外链为绝对路径
    pub fn resolve_attachment_path(&self, attachment: &Attachment) -> PathBuf {
        let path = Path::new(&attachment.path);
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.paths.root.join(path)
        }
    }

    /// 收集指定条目中所有链接附件的转存任务
    pub fn localization_jobs(&self, item_ids: &[String]) -> Vec<LocalizationJob> {
        let mut jobs = Vec::new();
        for item_id in item_ids {
            let Some(item) = self.items.get(item_id) else {
                continue;
            };
            for attachment in &item.attachments {
                if attachment.storage_mode == StorageMode::Managed {
                    continue;
                }
                jobs.push(LocalizationJob {
                    item_id: item_id.clone(),
                    attachment_id: attachment.id.clone(),
                    source: self.resolve_attachment_path(attachment),
                });
            }
        }
        jobs
    }

    /// 把转存结果写回条目：每个条目只落盘一次，失败项保留原链接状态
    pub fn apply_localization(&mut self, results: Vec<LocalizationResult>) -> LocalizationSummary {
        let mut summary = LocalizationSummary::default();
        let mut by_item: HashMap<String, Vec<LocalizationResult>> = HashMap::new();
        for result in results {
            by_item
                .entry(result.item_id.clone())
                .or_default()
                .push(result);
        }

        for (item_id, results) in by_item {
            let Some(mut item) = self.items.get(&item_id).cloned() else {
                continue;
            };
            let mut changed = false;
            for result in results {
                if let Some(error) = result.error {
                    summary.failed += 1;
                    if summary.errors.len() < 5 {
                        summary.errors.push(error);
                    }
                    continue;
                }
                if let Some(attachment) =
                    item.attachments.iter_mut().find(|a| a.id == result.attachment_id)
                {
                    attachment.storage_mode = StorageMode::Managed;
                    attachment.filename = result.filename;
                    attachment.path = result.path;
                    changed = true;
                    summary.localized += 1;
                }
            }
            if changed {
                if let Err(err) = self.upsert_item(item) {
                    summary.failed += 1;
                    if summary.errors.len() < 5 {
                        summary.errors.push(err.to_string());
                    }
                }
            }
        }
        summary
    }

    /// 把多条条目合并进 primary：补空字段、并集关键词/附件/分组，随后删除被合并条目
    pub fn merge_items(
        &mut self,
        primary_id: &str,
        other_ids: &[String],
    ) -> Result<MergeSummary, StoreError> {
        let Some(mut primary) = self.items.get(primary_id).cloned() else {
            return Err(StoreError::ItemNotFound(primary_id.to_string()));
        };
        let mut target_groups = self
            .item_to_groups
            .get(primary_id)
            .cloned()
            .unwrap_or_default();
        let mut summary = MergeSummary::default();

        for other_id in other_ids {
            if other_id == primary_id {
                continue;
            }
            let Some(mut other) = self.items.get(other_id).cloned() else {
                continue;
            };
            // 先把被合并条目的托管附件搬进主条目目录，之后删除其 storage 目录才不会丢文件
            self.relocate_managed_files(&mut other, other_id, primary_id);
            merge_item_fields(&mut primary, &other);
            if let Some(groups) = self.item_to_groups.get(other_id) {
                target_groups.extend(groups.iter().cloned());
            }
            self.delete_item(other_id)?;
            summary.merged += 1;
        }

        if summary.merged > 0 {
            self.upsert_item(primary)?;
            for group_id in target_groups {
                self.add_item_to_group(&group_id, primary_id)?;
            }
        }
        Ok(summary)
    }

    /// 合并前把 source 条目的托管附件搬进 primary 的 storage 目录，并改写附件路径，
    /// 这样随后删除 source 的 storage/<id>/ 不会连带删掉已并入主条目的文件。
    fn relocate_managed_files(&self, item: &mut Item, from_id: &str, to_id: &str) {
        if from_id == to_id {
            return;
        }
        let from_dir = self.paths.storage.join(from_id);
        if !from_dir.exists() {
            return;
        }
        let to_dir = self.paths.storage.join(to_id);
        if fs::create_dir_all(&to_dir).is_err() {
            return;
        }
        for attachment in &mut item.attachments {
            if attachment.storage_mode != StorageMode::Managed {
                continue;
            }
            let source = self.resolve_attachment_path(attachment);
            if !source.starts_with(&from_dir) || !source.is_file() {
                continue;
            }
            let filename = source
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("attachment.bin");
            let dest = unique_destination(&to_dir, filename);
            if move_file(&source, &dest).is_err() {
                continue;
            }
            attachment.filename = dest
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("attachment.bin")
                .to_string();
            attachment.path = attachment_path_value(&self.paths.root, &dest);
        }
    }

    /// 记录一次本进程写入，文件监听器据此忽略自身产生的事件
    fn track_write(&self, path: &Path) {
        let mut writes = self
            .recent_writes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        writes.retain(|_, at| at.elapsed() < RECENT_WRITE_TTL);
        writes.insert(normalize_write_path(path), Instant::now());
    }

    pub fn uncategorized_item_ids(&self) -> Vec<String> {
        self.items
            .keys()
            .filter(|id| {
                self.item_to_groups
                    .get(*id)
                    .map_or(true, |set| set.is_empty())
            })
            .cloned()
            .collect()
    }
}

/// 统一转成绝对路径，保证监听器与应用内写入使用同一把 key
pub fn normalize_write_path(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

/// 判断某个文件变化是否由本进程刚刚写入触发
pub fn is_recent_internal_write(path: &Path, recent: &RecentWrites) -> bool {
    let mut writes = recent
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    writes.retain(|_, at| at.elapsed() < RECENT_WRITE_TTL);
    writes.contains_key(&normalize_write_path(path))
}

/// 合并两条条目的元数据：只补空字段，关键词/附件/分组取并集
fn merge_item_fields(target: &mut Item, source: &Item) {
    if target.title.trim().is_empty() {
        target.title = source.title.clone();
    }
    if target.authors.is_empty() {
        target.authors = source.authors.clone();
    }
    if target.year.is_none() {
        target.year = source.year;
    }
    if target.venue.trim().is_empty() {
        target.venue = source.venue.clone();
    }
    if target.abstract_text.trim().is_empty() {
        target.abstract_text = source.abstract_text.clone();
    }
    if target.citekey.trim().is_empty() {
        target.citekey = source.citekey.clone();
    }
    merge_publication(&mut target.publication, &source.publication);
    for (key, value) in &source.identifiers {
        target
            .identifiers
            .entry(key.clone())
            .or_insert_with(|| value.clone());
    }
    for keyword in &source.keywords {
        if !target.keywords.contains(keyword) {
            target.keywords.push(keyword.clone());
        }
    }
    for tag in &source.tags {
        let normalized = tags::normalize_tag(tag);
        if !target
            .tags
            .iter()
            .any(|existing| tags::normalize_tag(existing) == normalized)
        {
            target.tags.push(tag.clone());
        }
    }
    if !source.notes.trim().is_empty()
        && !target.notes.contains(source.notes.trim())
    {
        if !target.notes.trim().is_empty() {
            target.notes.push_str("\n\n");
        }
        target.notes.push_str(source.notes.trim());
    }
    for attachment in &source.attachments {
        if !target
            .attachments
            .iter()
            .any(|existing| existing.path == attachment.path)
        {
            target.attachments.push(attachment.clone());
        }
    }
    if target.agent_metadata.summary.trim().is_empty() {
        target.agent_metadata.summary = source.agent_metadata.summary.clone();
    }
    for claim in &source.agent_metadata.key_claims {
        if !target.agent_metadata.key_claims.contains(claim) {
            target.agent_metadata.key_claims.push(claim.clone());
        }
    }
    if target.agent_metadata.read_status == ReadStatus::Unread {
        target.agent_metadata.read_status = source.agent_metadata.read_status.clone();
    }
}

fn merge_publication(target: &mut Publication, source: &Publication) {
    macro_rules! fill {
        ($($field:ident),* $(,)?) => {
            $(
                if target.$field.trim().is_empty() && !source.$field.trim().is_empty() {
                    target.$field = source.$field.trim().to_string();
                }
            )*
        };
    }
    fill!(
        volume,
        issue,
        pages,
        num_pages,
        publisher,
        place,
        edition,
        series,
        series_number,
        journal_abbreviation,
        issn,
        isbn,
        language,
        short_title,
        section,
        conference_name,
        meeting_name,
        archive,
        archive_location,
        library_catalog,
        call_number,
        rights,
    );
    for (key, value) in &source.extra {
        if !value.trim().is_empty() {
            target
                .extra
                .entry(key.clone())
                .or_insert_with(|| value.trim().to_string());
        }
    }
}

/// 在后台线程把链接附件复制进 storage/<item_id>/，不改动内存中的 LibraryStore。
/// 调用方拿到结果后应在界面线程调用 `apply_localization` 一次性写回。
pub fn localize_files(paths: &LibraryPaths, jobs: Vec<LocalizationJob>) -> Vec<LocalizationResult> {
    jobs.into_iter()
        .map(|job| localize_one(paths, job))
        .collect()
}

fn localize_one(paths: &LibraryPaths, job: LocalizationJob) -> LocalizationResult {
    let source_filename = job
        .source
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("attachment.bin")
        .to_string();
    let fail = |message: String| LocalizationResult {
        item_id: job.item_id.clone(),
        attachment_id: job.attachment_id.clone(),
        filename: source_filename.clone(),
        path: String::new(),
        error: Some(message),
    };

    if !job.source.is_file() {
        return fail(format!("源文件不存在：{}", job.source.display()));
    }
    let item_dir = paths.storage.join(&job.item_id);
    if let Err(err) = fs::create_dir_all(&item_dir) {
        return fail(format!("创建 storage 目录失败：{err}"));
    }

    // 链接文件本来就在 storage/<item_id>/ 中：只需切换 storage_mode，无需复制
    let existing = item_dir.join(&source_filename);
    if same_file(&existing, &job.source) {
        return LocalizationResult {
            item_id: job.item_id,
            attachment_id: job.attachment_id,
            filename: source_filename,
            path: attachment_path_value(&paths.root, &existing),
            error: None,
        };
    }

    let dest = unique_destination(&item_dir, &source_filename);
    if let Err(err) = fs::copy(&job.source, &dest) {
        return fail(format!("复制失败：{err}"));
    }
    let filename = dest
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("attachment.bin")
        .to_string();
    LocalizationResult {
        item_id: job.item_id,
        attachment_id: job.attachment_id,
        filename,
        path: attachment_path_value(&paths.root, &dest),
        error: None,
    }
}

/// 目标目录已有同名文件时追加 -2、-3 后缀，避免覆盖已有附件
fn unique_destination(dir: &Path, filename: &str) -> PathBuf {
    let candidate = dir.join(filename);
    if !candidate.exists() {
        return candidate;
    }
    let path = Path::new(filename);
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("attachment");
    let extension = path.extension().and_then(|ext| ext.to_str());
    for index in 2..10_000 {
        let name = match extension {
            Some(extension) => format!("{stem}-{index}.{extension}"),
            None => format!("{stem}-{index}"),
        };
        let candidate = dir.join(name);
        if !candidate.exists() {
            return candidate;
        }
    }
    dir.join(format!("{stem}-{}", ulid::Ulid::new()))
}

fn same_file(left: &Path, right: &Path) -> bool {
    match (fs::canonicalize(left), fs::canonicalize(right)) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}

/// 同盘直接 rename；跨盘时退化为复制后删除源文件
fn move_file(source: &Path, dest: &Path) -> std::io::Result<()> {
    match fs::rename(source, dest) {
        Ok(()) => Ok(()),
        Err(_) => {
            fs::copy(source, dest)?;
            fs::remove_file(source)
        }
    }
}

fn attachment_path_value(root: &Path, dest: &Path) -> String {
    match dest.strip_prefix(root) {
        Ok(rel) => rel.to_string_lossy().replace('\\', "/"),
        Err(_) => dest.to_string_lossy().to_string(),
    }
}

fn group_path(paths: &LibraryPaths, group: &Group) -> PathBuf {
    let dir = match group.kind {
        GroupKind::Collection => &paths.groups,
        GroupKind::Subject => &paths.subjects,
    };
    dir.join(format!("{}.json", group.id))
}

/// 原子写入：先写同目录临时文件再 rename，防止智能体读取到半截 JSON
pub fn write_json_atomic<T: Serialize>(target: &Path, data: &T) -> Result<(), StoreError> {
    let tmp = target.with_extension(format!("tmp.{}", ulid::Ulid::new()));
    let json = serde_json::to_string_pretty(data)?;
    fs::write(&tmp, json)?;
    fs::rename(&tmp, target)?;
    Ok(())
}

fn load_json_dir<T: serde::de::DeserializeOwned + Send>(dir: &Path) -> anyhow::Result<Vec<T>> {
    let entries: Vec<PathBuf> = fs::read_dir(dir)?
        .filter_map(|e| e.ok().map(|entry| entry.path()))
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("json"))
        .collect();

    let parsed: Vec<T> = entries
        .par_iter()
        .filter_map(|path| {
            let raw = fs::read_to_string(path).ok()?;
            serde_json::from_str::<T>(&raw).ok()
        })
        .collect();

    Ok(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::ItemType;

    #[test]
    fn test_library_crud_and_reload() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = LibraryStore::open(dir.path()).unwrap();

        assert!(dir.path().join("items").is_dir());
        assert!(dir.path().join("groups").is_dir());
        assert!(dir.path().join("subjects").is_dir());
        assert!(dir.path().join("storage").is_dir());

        let item = Item::new("Attention Is All You Need", ItemType::ConferencePaper);
        let item_id = item.id.clone();
        store.upsert_item(item).unwrap();

        let group = Group::new("Transformer 经典", GroupKind::Collection, None);
        let group_id = group.id.clone();
        store.upsert_group(group).unwrap();
        store.add_item_to_group(&group_id, &item_id).unwrap();

        // 学科分组落到 subjects/ 目录
        let subject = Group::new("计算机科学", GroupKind::Subject, None);
        let subject_id = subject.id.clone();
        store.upsert_group(subject).unwrap();
        assert!(
            dir.path()
                .join("subjects")
                .join(format!("{subject_id}.json"))
                .is_file()
        );

        // 重新从磁盘加载验证持久化
        let reloaded = LibraryStore::open(dir.path()).unwrap();
        assert_eq!(reloaded.items.len(), 1);
        assert_eq!(reloaded.groups.len(), 2);
        assert!(
            reloaded
                .item_to_groups
                .get(&item_id)
                .unwrap()
                .contains(&group_id)
        );
        assert_eq!(reloaded.config.library_name, "MyScholarLibrary");
    }

    #[test]
    fn test_delete_item_cleans_group_membership() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = LibraryStore::open(dir.path()).unwrap();

        let item = Item::new("Graph Neural Networks", ItemType::JournalArticle);
        let item_id = item.id.clone();
        store.upsert_item(item).unwrap();

        let group = Group::new("GNN 阅读清单", GroupKind::Collection, None);
        let group_id = group.id.clone();
        store.upsert_group(group).unwrap();
        store.add_item_to_group(&group_id, &item_id).unwrap();
        assert!(store.uncategorized_item_ids().is_empty());

        store.delete_item(&item_id).unwrap();
        assert!(store.items.is_empty());
        assert!(store.groups[&group_id].item_ids.is_empty());
        assert!(!store.item_to_groups.contains_key(&item_id));

        // 删除结果需要落盘：重新打开后分组 JSON 中不再残留该条目
        let reloaded = LibraryStore::open(dir.path()).unwrap();
        assert!(reloaded.groups[&group_id].item_ids.is_empty());
        assert!(reloaded.items.is_empty());
    }

    #[test]
    fn test_batch_group_membership_and_delete_group_reparents_children() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = LibraryStore::open(dir.path()).unwrap();

        let first = Item::new("Deep Residual Learning", ItemType::ConferencePaper);
        let second = Item::new("BERT", ItemType::ConferencePaper);
        let ids = vec![first.id.clone(), second.id.clone()];
        store.upsert_item(first).unwrap();
        store.upsert_item(second).unwrap();

        let root = Group::new("深度学习", GroupKind::Collection, None);
        let root_id = root.id.clone();
        store.upsert_group(root).unwrap();

        let child = Group::new("经典论文", GroupKind::Collection, Some(root_id.clone()));
        let child_id = child.id.clone();
        store.upsert_group(child).unwrap();

        // 批量加入应只计算新成员，重复加入不重复计数
        assert_eq!(store.add_items_to_group(&child_id, &ids).unwrap(), 2);
        assert_eq!(store.add_items_to_group(&child_id, &ids).unwrap(), 0);
        assert_eq!(store.groups[&child_id].item_ids.len(), 2);

        // 删除父分组后，子分组上移为根分组，且条目归属不变
        store.delete_group(&root_id).unwrap();
        assert!(!store.groups.contains_key(&root_id));
        assert_eq!(store.groups[&child_id].parent_id, None);

        let reloaded = LibraryStore::open(dir.path()).unwrap();
        assert!(!reloaded.groups.contains_key(&root_id));
        assert_eq!(reloaded.groups[&child_id].item_ids.len(), 2);
    }

    #[test]
    fn test_localize_linked_attachment_moves_file_into_storage() {
        let dir = tempfile::tempdir().unwrap();
        let external = tempfile::tempdir().unwrap();
        let source = external.path().join("paper.pdf");
        fs::write(&source, b"%PDF-1.7 linked").unwrap();

        let mut store = LibraryStore::open(dir.path()).unwrap();
        let item = Item::new("Linked paper", ItemType::JournalArticle);
        let item_id = item.id.clone();
        store.upsert_item(item).unwrap();
        let attachment = store
            .attach_linked_file(&item_id, &source, "primary_pdf", "application/pdf")
            .unwrap();
        assert_eq!(attachment.storage_mode, StorageMode::Linked);

        let jobs = store.localization_jobs(&[item_id.clone()]);
        assert_eq!(jobs.len(), 1);
        let results = localize_files(&store.paths, jobs);
        assert!(results[0].error.is_none(), "{:?}", results[0].error);

        let summary = store.apply_localization(results);
        assert_eq!(summary.localized, 1);
        assert_eq!(summary.failed, 0);
        let item = &store.items[&item_id];
        let attachment = &item.attachments[0];
        assert_eq!(attachment.storage_mode, StorageMode::Managed);
        assert_eq!(attachment.filename, "paper.pdf");
        let resolved = store.resolve_attachment_path(attachment);
        assert!(resolved.is_file());
        assert!(resolved.starts_with(dir.path().join("storage").join(&item_id)));
        // 只复制不删除源文件，Zotero 等外部库仍可继续使用
        assert!(source.is_file());

        // 重新加载后托管状态仍然保留
        let reloaded = LibraryStore::open(dir.path()).unwrap();
        assert_eq!(
            reloaded.items[&item_id].attachments[0].storage_mode,
            StorageMode::Managed
        );
    }

    #[test]
    fn test_localize_avoids_filename_collision() {
        let dir = tempfile::tempdir().unwrap();
        let first_dir = tempfile::tempdir().unwrap();
        let second_dir = tempfile::tempdir().unwrap();
        let first = first_dir.path().join("paper.pdf");
        let second = second_dir.path().join("paper.pdf");
        fs::write(&first, b"first").unwrap();
        fs::write(&second, b"second").unwrap();

        let mut store = LibraryStore::open(dir.path()).unwrap();
        let item = Item::new("Two PDFs", ItemType::JournalArticle);
        let item_id = item.id.clone();
        store.upsert_item(item).unwrap();
        store
            .attach_linked_file(&item_id, &first, "primary_pdf", "application/pdf")
            .unwrap();
        store
            .attach_linked_file(&item_id, &second, "supplement", "application/pdf")
            .unwrap();

        let jobs = store.localization_jobs(&[item_id.clone()]);
        assert_eq!(jobs.len(), 2);
        let results = localize_files(&store.paths, jobs);
        assert!(results.iter().all(|result| result.error.is_none()));
        let summary = store.apply_localization(results);
        assert_eq!(summary.localized, 2);

        let attachments = &store.items[&item_id].attachments;
        let mut names: Vec<_> = attachments
            .iter()
            .map(|attachment| attachment.filename.clone())
            .collect();
        names.sort();
        assert_eq!(names, vec!["paper-2.pdf", "paper.pdf"]);
        for attachment in attachments {
            assert!(store.resolve_attachment_path(attachment).is_file());
        }
    }

    #[test]
    fn test_merge_items_combines_fields_attachments_and_groups() {
        let dir = tempfile::tempdir().unwrap();
        let external = tempfile::tempdir().unwrap();
        let pdf = external.path().join("supplement.pdf");
        fs::write(&pdf, b"%PDF").unwrap();

        let mut store = LibraryStore::open(dir.path()).unwrap();
        let mut primary = Item::new("Primary", ItemType::JournalArticle);
        primary.keywords = vec!["alpha".to_string()];
        let primary_id = primary.id.clone();
        store.upsert_item(primary).unwrap();

        let mut secondary = Item::new("Primary", ItemType::JournalArticle);
        secondary.year = Some(2022);
        secondary.venue = "Nature".to_string();
        secondary.keywords = vec!["alpha".to_string(), "beta".to_string()];
        secondary
            .identifiers
            .insert("doi".to_string(), "10.1000/test".to_string());
        secondary.publication.pages = "1-10".to_string();
        secondary.notes = "merged note".to_string();
        let secondary_id = secondary.id.clone();
        store.upsert_item(secondary).unwrap();
        store
            .attach_linked_file(&secondary_id, &pdf, "supplement", "application/pdf")
            .unwrap();

        let mut group = Group::new("组", GroupKind::Collection, None);
        let group_id = group.id.clone();
        store.upsert_group(group.clone()).unwrap();
        group.item_ids = vec![secondary_id.clone()];
        store.upsert_group(group).unwrap();

        let summary = store
            .merge_items(&primary_id, &[secondary_id.clone()])
            .unwrap();
        assert_eq!(summary.merged, 1);
        assert!(!store.items.contains_key(&secondary_id));
        let item = &store.items[&primary_id];
        assert_eq!(item.year, Some(2022));
        assert_eq!(item.venue, "Nature");
        assert_eq!(item.keywords, vec!["alpha", "beta"]);
        assert_eq!(item.publication.pages, "1-10");
        assert_eq!(item.identifiers.get("doi").map(String::as_str), Some("10.1000/test"));
        assert_eq!(item.notes, "merged note");
        assert_eq!(item.attachments.len(), 1);
        assert!(store.resolve_attachment_path(&item.attachments[0]).is_file());
        assert!(store.groups[&group_id].item_ids.contains(&primary_id));
        assert!(!store.groups[&group_id].item_ids.contains(&secondary_id));
    }

    #[test]
    fn test_merge_moves_managed_files_and_delete_cleans_storage() {
        let dir = tempfile::tempdir().unwrap();
        let external = tempfile::tempdir().unwrap();
        let pdf = external.path().join("paper.pdf");
        fs::write(&pdf, b"%PDF-1.7").unwrap();

        let mut store = LibraryStore::open(dir.path()).unwrap();
        let primary = Item::new("Primary", ItemType::JournalArticle);
        let primary_id = primary.id.clone();
        store.upsert_item(primary).unwrap();

        let secondary = Item::new("Primary", ItemType::JournalArticle);
        let secondary_id = secondary.id.clone();
        store.upsert_item(secondary).unwrap();
        store
            .attach_managed_file(&secondary_id, &pdf, "primary_pdf", "application/pdf")
            .unwrap();
        let secondary_dir = store.paths.storage.join(&secondary_id);
        assert!(secondary_dir.join("paper.pdf").is_file());

        // 合并后托管附件随条目搬到主条目目录，源目录被清空
        store
            .merge_items(&primary_id, &[secondary_id.clone()])
            .unwrap();
        let managed = store.items[&primary_id]
            .attachments
            .iter()
            .find(|attachment| attachment.storage_mode == StorageMode::Managed)
            .cloned()
            .expect("托管附件应已并入主条目");
        let resolved = store.resolve_attachment_path(&managed);
        assert!(resolved.is_file());
        assert!(resolved.starts_with(store.paths.storage.join(&primary_id)));
        assert!(!secondary_dir.exists());

        // 删除条目时连带删除托管附件与全文缓存
        let cache_file = store.paths.cache_extracted.join(format!("{primary_id}.md"));
        fs::write(&cache_file, "# cached").unwrap();
        store.delete_item(&primary_id).unwrap();
        assert!(!store.paths.storage.join(&primary_id).exists());
        assert!(!cache_file.exists());
    }

    #[test]
    fn test_delete_attachment_removes_managed_file_only() {
        let dir = tempfile::tempdir().unwrap();
        let external = tempfile::tempdir().unwrap();
        let pdf = external.path().join("paper.pdf");
        fs::write(&pdf, b"%PDF").unwrap();

        let mut store = LibraryStore::open(dir.path()).unwrap();
        let item = Item::new("Attachment owner", ItemType::JournalArticle);
        let item_id = item.id.clone();
        store.upsert_item(item).unwrap();

        let managed = store
            .attach_managed_file(&item_id, &pdf, "primary_pdf", "application/pdf")
            .unwrap();
        let linked = store
            .attach_linked_file(&item_id, &pdf, "supplement", "application/pdf")
            .unwrap();
        let managed_path = store.resolve_attachment_path(&managed);
        assert!(managed_path.is_file());

        store.delete_attachment(&item_id, &managed.id).unwrap();
        assert!(!managed_path.exists());
        assert_eq!(store.items[&item_id].attachments.len(), 1);

        store.delete_attachment(&item_id, &linked.id).unwrap();
        assert!(pdf.is_file(), "外链附件只解除引用，不删外部文件");
        assert!(store.items[&item_id].attachments.is_empty());
    }

    #[test]
    fn test_save_config_switches_storage_without_moving_existing_attachments() {
        let dir = tempfile::tempdir().unwrap();
        let external = tempfile::tempdir().unwrap();
        let mut store = LibraryStore::open(dir.path()).unwrap();
        let item = Item::new("Paper", ItemType::JournalArticle);
        let id = item.id.clone();
        store.upsert_item(item).unwrap();
        let pdf = dir.path().join("paper.pdf");
        fs::write(&pdf, b"%PDF").unwrap();

        let config = LibraryConfig {
            library_name: "水文文献".into(),
            storage_root: "papers/pdf".into(),
            auto_extract_pdf_text: false,
            default_citation_format: CitationFormat::Ris.storage_key().into(),
            view: Default::default(),
        };
        store.save_config(config.clone()).unwrap();
        let first = store
            .attach_managed_file(&id, &pdf, "primary_pdf", "application/pdf")
            .unwrap();
        assert_eq!(first.path, format!("papers/pdf/{id}/paper.pdf"));
        let mut store = LibraryStore::open(dir.path()).unwrap();
        assert_eq!(store.config, config);
        assert_eq!(store.default_citation_style().key, "ris");

        let storage_root = external.path().join("新附件");
        store
            .save_config(LibraryConfig {
                storage_root: storage_root.clone(),
                ..config
            })
            .unwrap();
        let unrelated = storage_root.join(&id).join("paper.pdf");
        fs::create_dir_all(storage_root.join(&id)).unwrap();
        fs::write(&unrelated, b"other").unwrap();
        let second = store
            .attach_managed_file(&id, &pdf, "supplement", "application/pdf")
            .unwrap();
        assert_eq!(
            Path::new(&second.path),
            storage_root.join(&id).join("paper-2.pdf")
        );
        assert_eq!(second.filename, "paper-2.pdf");
        let mut reloaded = LibraryStore::open(dir.path()).unwrap();
        assert_eq!(reloaded.paths.storage, storage_root);
        for attachment in &reloaded.items[&id].attachments {
            assert_eq!(
                fs::read(reloaded.resolve_attachment_path(attachment)).unwrap(),
                b"%PDF"
            );
        }

        reloaded.delete_item(&id).unwrap();
        assert!(reloaded.resolve_attachment_path(&first).is_file());
        assert!(!reloaded.resolve_attachment_path(&second).exists());
        assert_eq!(fs::read(&unrelated).unwrap(), b"other");
    }

    #[test]
    fn test_failed_config_save_preserves_active_and_persisted_settings() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = LibraryStore::open(dir.path()).unwrap();
        let original = store.config.clone();
        let storage = store.paths.storage.clone();
        let raw = fs::read(&store.paths.config_file).unwrap();
        let mut draft = original.clone();
        draft.library_name = "  ".into();
        assert!(matches!(
            store.save_config(draft.clone()),
            Err(StoreError::InvalidConfig(_))
        ));
        draft.library_name = "New name".into();
        draft.storage_root = PathBuf::new();
        assert!(matches!(
            store.save_config(draft.clone()),
            Err(StoreError::InvalidConfig(_))
        ));
        draft.storage_root = store.paths.config_file.clone();
        assert!(matches!(
            store.save_config(draft),
            Err(StoreError::StorageDirectory { .. })
        ));
        assert_eq!(fs::read(&store.paths.config_file).unwrap(), raw);

        // 目标为目录时，临时文件可以写入，但最终的原子替换会失败。
        store.paths.config_file = dir.path().join("items");
        let draft = LibraryConfig {
            storage_root: "new-storage".into(),
            ..original.clone()
        };
        assert!(matches!(store.save_config(draft), Err(StoreError::Io(_))));
        assert_eq!(store.config, original);
        assert_eq!(store.paths.storage, storage);
        assert_eq!(LibraryStore::open(dir.path()).unwrap().config, original);
    }

    #[test]
    fn test_view_config_defaults_and_persists() {
        use crate::config::{CONFIG_FILENAME, ViewConfig};

        let dir = tempfile::tempdir().unwrap();
        // 旧版 config.json 缺少 view 字段时按默认列与默认排序加载
        fs::write(
            dir.path().join(CONFIG_FILENAME),
            r#"{"library_name":"旧库","storage_root":"storage","auto_extract_pdf_text":true,"default_citation_format":"apa"}"#,
        )
        .unwrap();
        let mut store = LibraryStore::open(dir.path()).unwrap();
        assert_eq!(store.config.view, ViewConfig::default());

        store
            .save_config(LibraryConfig {
                view: ViewConfig {
                    visible_columns: vec!["title".into(), "year".into()],
                    sort_column: "title".into(),
                    sort_ascending: true,
                },
                ..store.config.clone()
            })
            .unwrap();
        let reloaded = LibraryStore::open(dir.path()).unwrap();
        assert_eq!(reloaded.config.view.visible_columns, vec!["title", "year"]);
        assert_eq!(reloaded.config.view.sort_column, "title");
        assert!(reloaded.config.view.sort_ascending);
    }

    #[test]
    fn test_default_citation_format_persists() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = LibraryStore::open(dir.path()).unwrap();
        assert_eq!(store.default_citation_style().key, "apa");
        store.set_default_citation_style("gbt7714").unwrap();

        let reloaded = LibraryStore::open(dir.path()).unwrap();
        assert_eq!(reloaded.default_citation_style().key, "gbt7714");
        assert_eq!(reloaded.config.default_citation_format, "gbt7714");
    }

    #[test]
    fn test_custom_citation_style_loads_and_becomes_default() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = LibraryStore::open(dir.path()).unwrap();

        // 首次打开样式文件时写入示例，重新加载后出现在格式列表中
        let path = store.ensure_citation_styles_file().unwrap();
        assert!(path.is_file());
        store.reload_citation_styles().unwrap();
        assert!(store.citation_style("custom_example").is_some());
        assert!(store.citation_styles().len() > 6);

        store.set_default_citation_style("custom_example").unwrap();
        let reloaded = LibraryStore::open(dir.path()).unwrap();
        let style = reloaded.default_citation_style();
        assert_eq!(style.key, "custom_example");
        assert!(!style.is_builtin());
    }

    #[test]
    fn test_tag_index_tracks_upsert_merge_and_delete() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = LibraryStore::open(dir.path()).unwrap();

        // 关键词自动成为标签，并写入库内 indexes/tags.sqlite
        let mut first = Item::new("第一篇", ItemType::JournalArticle);
        first.keywords = vec!["Transformer".into()];
        let first_id = first.id.clone();
        store.upsert_item(first).unwrap();
        store.flush_tag_index();
        assert!(store.tags["transformer"].item_ids.contains(&first_id));

        let index = TagIndex::open(&store.paths).unwrap();
        assert_eq!(
            index.items_for_tag("transformer").unwrap(),
            vec![first_id.clone()]
        );

        // 合并时标签取并集，被合并条目的标签不残留
        let mut second = Item::new("第二篇", ItemType::JournalArticle);
        second.tags = vec!["必读".into()];
        let second_id = second.id.clone();
        store.upsert_item(second).unwrap();
        store.merge_items(&first_id, &[second_id.clone()]).unwrap();
        store.flush_tag_index();
        assert!(store.tags["必读"].item_ids.contains(&first_id));
        assert!(!store.tags["必读"].item_ids.contains(&second_id));

        // 删除条目后标签桶与索引库同步清理
        store.delete_item(&first_id).unwrap();
        store.flush_tag_index();
        assert!(store.tags.is_empty());
        let index = TagIndex::open(&store.paths).unwrap();
        assert!(index.items_for_tag("transformer").unwrap().is_empty());
        assert!(index.items_for_tag("必读").unwrap().is_empty());

        // 重新打开库时索引从条目 JSON 重建
        let mut again = Item::new("第三篇", ItemType::JournalArticle);
        again.tags = vec!["重建".into()];
        store.upsert_item(again).unwrap();
        store.flush_tag_index();
        let reloaded = LibraryStore::open(dir.path()).unwrap();
        let index = TagIndex::open(&reloaded.paths).unwrap();
        assert_eq!(index.items_for_tag("重建").unwrap().len(), 1);
    }
}
