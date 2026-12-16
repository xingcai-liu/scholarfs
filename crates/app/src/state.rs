use gpui_kit::gpui::*;
use scholarfs_core::citation::CitationStyle;
use scholarfs_core::config::LibraryConfig;
use scholarfs_core::indexer::{self, SearchIndex};
use scholarfs_core::importer::{self, ImportCandidate, ImportReport};
use scholarfs_core::models::{Group, GroupKind, Item, ItemType, ReadStatus};
use scholarfs_core::store::{LibraryStore, LocalizationResult, LocalizationSummary, StoreError};
use scholarfs_core::tags;
use scholarfs_core::watcher::LibraryChange;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// 左栏导航过滤条件
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NavFilter {
    /// 全部条目
    All,
    /// 未归入任何分组的条目
    Uncategorized,
    /// AI 已解析的条目
    Analyzed,
    /// 某个自定义分组或学科分类
    Group(String),
    /// 某个标签下的条目（存放归一化标签键）
    Tag(String),
}

/// 文献库状态变化事件，供左中右三栏联动刷新
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LibraryEvent {
    /// 条目集合或条目内容发生变化
    ItemsChanged,
    /// 分组树结构发生变化（新建、重命名、删除）
    GroupsChanged,
    /// 标签集合发生变化（新增、删除、关键词更新）
    TagsChanged,
    /// 导航过滤条件或搜索关键词发生变化
    FilterChanged,
    /// 当前选中的条目发生变化
    SelectionChanged,
    /// 多选复选框集合发生变化
    CheckedChanged,
    /// 单条条目的元数据被外部刷新（如按 DOI 更新）
    ItemRefreshed {
        item_id: String,
        /// 实际发生变化的表单字段键，供详情面板高亮
        fields: Vec<String>,
    },
    /// 按 DOI 抓取 PDF 结束（error 为空表示已成功挂载附件）
    PdfFetched {
        item_id: String,
        error: Option<String>,
    },
    /// 设置项（如默认引文格式）发生变化
    SettingsChanged,
}

/// 从中栏表格拖拽到左栏分组时携带的数据
#[derive(Clone, Debug)]
pub struct DraggedItemIds(pub Vec<String>);

/// 单个条目/小批量导入时才自动抽取 PDF 全文；数千条的迁移交给用户后续按需处理
pub const AUTO_PDF_EXTRACT_LIMIT: usize = 50;

/// 全局状态总线：持有内存索引、当前导航过滤、搜索结果与选中条目
pub struct LibraryState {
    pub store: LibraryStore,
    /// SQLite FTS5 全文索引（打开失败时为 None，搜索自动退回内存匹配）
    pub index: Option<SearchIndex>,
    pub filter: NavFilter,
    pub search_query: String,
    /// 经过导航过滤与搜索过滤后、按年份倒序排列的条目 ID
    pub filtered_item_ids: Vec<String>,
    pub selected_item_id: Option<String>,
    /// 多选复选框（保持点击顺序，供批量引文/合并/删除使用）
    pub checked_item_ids: Vec<String>,
}

impl LibraryState {
    pub fn new(store: LibraryStore) -> Self {
        let index = match SearchIndex::open(&store.paths) {
            Ok(index) => Some(index),
            Err(err) => {
                eprintln!("打开全文索引失败，搜索将退回内存匹配: {err}");
                None
            }
        };
        let mut this = Self {
            store,
            index,
            filter: NavFilter::All,
            search_query: String::new(),
            filtered_item_ids: Vec::new(),
            selected_item_id: None,
            checked_item_ids: Vec::new(),
        };
        this.rebuild_index();
        this.recompute();
        this
    }

    pub fn selected_item(&self) -> Option<&Item> {
        self.selected_item_id
            .as_ref()
            .and_then(|id| self.store.items.get(id))
    }

    pub fn group(&self, group_id: &str) -> Option<&Group> {
        self.store.groups.get(group_id)
    }

    /// 当前过滤条件对应的树节点 ID（用于回显选中状态）
    pub fn filter_tree_id(&self) -> Option<SharedString> {
        match &self.filter {
            NavFilter::Group(id) => Some(SharedString::from(id.clone())),
            NavFilter::Tag(key) => Some(SharedString::from(format!("tag:{key}"))),
            _ => None,
        }
    }

    pub fn item_count(&self) -> usize {
        self.store.items.len()
    }

    pub fn uncategorized_count(&self) -> usize {
        self.store.uncategorized_item_ids().len()
    }

    pub fn analyzed_count(&self) -> usize {
        self.store
            .items
            .values()
            .filter(|item| matches!(item.agent_metadata.read_status, ReadStatus::Analyzed))
            .count()
    }

    pub fn set_filter(&mut self, filter: NavFilter, cx: &mut Context<Self>) {
        if self.filter == filter {
            return;
        }
        self.filter = filter;
        self.recompute();
        self.changed(LibraryEvent::FilterChanged, cx);
    }

    pub fn set_search_query(&mut self, query: String, cx: &mut Context<Self>) {
        if self.search_query == query {
            return;
        }
        self.search_query = query;
        self.recompute();
        self.changed(LibraryEvent::FilterChanged, cx);
    }

    pub fn select_item(&mut self, item_id: Option<String>, cx: &mut Context<Self>) {
        if self.selected_item_id == item_id {
            return;
        }
        self.selected_item_id = item_id;
        self.changed(LibraryEvent::SelectionChanged, cx);
    }

    /// 切换某个条目的多选状态
    pub fn toggle_checked_item(&mut self, item_id: &str, cx: &mut Context<Self>) {
        if let Some(position) = self
            .checked_item_ids
            .iter()
            .position(|id| id == item_id)
        {
            self.checked_item_ids.remove(position);
        } else {
            self.checked_item_ids.push(item_id.to_string());
        }
        self.changed(LibraryEvent::CheckedChanged, cx);
    }

    /// 批量操作目标：优先使用多选，其次退回当前单选行
    pub fn checked_or_selected_item_ids(&self) -> Vec<String> {
        if !self.checked_item_ids.is_empty() {
            self.checked_item_ids.clone()
        } else {
            self.selected_item_id.iter().cloned().collect()
        }
    }

    /// 删除条目（含全文索引与多选集合清理）
    pub fn delete_items(&mut self, item_ids: &[String], cx: &mut Context<Self>) -> usize {
        let mut deleted = 0;
        for item_id in item_ids {
            if self.store.delete_item(item_id).is_ok() {
                if let Some(index) = &self.index {
                    let _ = index.delete(item_id);
                }
                deleted += 1;
            }
        }
        if deleted == 0 {
            return 0;
        }
        self.store.flush_tag_index();
        self.checked_item_ids
            .retain(|id| !item_ids.iter().any(|removed| removed == id));
        if self
            .selected_item_id
            .as_ref()
            .is_some_and(|id| item_ids.iter().any(|removed| removed == id))
        {
            self.selected_item_id = None;
        }
        self.recompute();
        self.changed(LibraryEvent::ItemsChanged, cx);
        self.changed(LibraryEvent::TagsChanged, cx);
        deleted
    }

    /// 删除条目上的一个附件（托管文件一并删除），并重建该条目的全文索引
    pub fn delete_attachment(
        &mut self,
        item_id: &str,
        attachment_id: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.store.delete_attachment(item_id, attachment_id).is_err() {
            return false;
        }
        self.reindex_item(item_id);
        self.changed(LibraryEvent::ItemsChanged, cx);
        true
    }

    /// 当前设置中的默认引文格式
    pub fn default_citation_style(&self) -> CitationStyle {
        self.store.default_citation_style()
    }

    /// 仅在配置落盘成功后通知各面板刷新。
    pub fn save_config(
        &mut self,
        config: LibraryConfig,
        cx: &mut Context<Self>,
    ) -> Result<(), StoreError> {
        self.store.save_config(config)?;
        // 视图配置中的排序列与方向会改变条目顺序
        self.recompute();
        self.changed(LibraryEvent::SettingsChanged, cx);
        Ok(())
    }

    /// 点击中间栏列标题切换排序：同一列翻转升降序，切换到新列时默认升序
    pub fn toggle_sort_column(&mut self, column: &str, cx: &mut Context<Self>) {
        let mut config = self.store.config.clone();
        if config.view.sort_column == column {
            config.view.sort_ascending = !config.view.sort_ascending;
        } else {
            config.view.sort_column = column.to_string();
            config.view.sort_ascending = true;
        }
        if let Err(err) = self.save_config(config, cx) {
            eprintln!("保存排序设置失败: {err}");
        }
    }

    /// 把 other_ids 合并进 primary_id，返回实际合并数量
    pub fn merge_selected_items(        &mut self,
        primary_id: &str,
        other_ids: &[String],
        cx: &mut Context<Self>,
    ) -> anyhow::Result<usize> {
        let summary = self.store.merge_items(primary_id, other_ids)?;
        if summary.merged == 0 {
            return Ok(0);
        }
        self.store.flush_tag_index();
        self.rebuild_index();
        self.checked_item_ids.clear();
        self.selected_item_id = Some(primary_id.to_string());
        self.recompute();
        self.changed(LibraryEvent::ItemsChanged, cx);
        self.changed(LibraryEvent::TagsChanged, cx);
        Ok(summary.merged)
    }

    /// 按 DOI / arXiv 刷新后，把抓取结果补进指定条目
    pub fn apply_refreshed_candidate(
        &mut self,
        item_id: &str,
        candidate: &ImportCandidate,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(mut item) = self.store.items.get(item_id).cloned() else {
            return false;
        };
        let tags_before = tags::effective_tags(&item);
        let before = item.clone();
        if !importer::merge_candidate_into_item(&mut item, candidate) {
            return false;
        }
        let fields = refreshed_field_keys(&before, &item);
        let tags_changed = tags_before != tags::effective_tags(&item);
        if self.store.upsert_item(item).is_err() {
            return false;
        }
        self.store.flush_tag_index();
        self.reindex_item(item_id);
        self.recompute();
        self.changed(
            LibraryEvent::ItemRefreshed {
                item_id: item_id.to_string(),
                fields,
            },
            cx,
        );
        if tags_changed {
            self.changed(LibraryEvent::TagsChanged, cx);
        }
        true
    }

    /// 按条目的 DOI / arXiv 编号在后台解析并下载 PDF，完成后自动归档为附件
    pub fn fetch_pdf(
        &mut self,
        item_id: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        let Some(item) = self.store.items.get(item_id) else {
            return Err("条目不存在");
        };
        // DOI 与 arXiv 同时存在时依次尝试，任一来源拿到 PDF 即停止
        let identifiers: Vec<String> = ["doi", "arxiv"]
            .iter()
            .filter_map(|key| item.identifiers.get(*key).cloned())
            .filter(|value| !value.trim().is_empty())
            .collect();
        if identifiers.is_empty() {
            return Err("该条目没有 DOI / arXiv 编号");
        }
        let stem = pdf_file_stem(item);
        let item_id = item_id.to_string();
        let download_dir = self.store.paths.cache.join("downloads");
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let mut last_error = None;
                    for identifier in identifiers {
                        match importer::remote::download_pdf(
                            &identifier,
                            &download_dir,
                            &stem,
                        ) {
                            Ok(path) => return Ok(path),
                            Err(err) => last_error = Some(err),
                        }
                    }
                    Err(last_error
                        .unwrap_or_else(|| anyhow::anyhow!("没有可用的 DOI / arXiv 编号")))
                })
                .await;
            let _ = this.update(cx, |state, cx| {
                let error = match result {
                    Ok(path) => {
                        let attached = state.attach_file(&item_id, &path, cx);
                        // attach_file 已复制到 storage，清理临时下载文件
                        let _ = std::fs::remove_file(&path);
                        (!attached).then(|| "PDF 已下载但归档失败".to_string())
                    }
                    Err(err) => Some(format!("{err:#}")),
                };
                state.changed(
                    LibraryEvent::PdfFetched {
                        item_id: item_id.clone(),
                        error,
                    },
                    cx,
                );
            });
        })
        .detach();
        Ok(())
    }

    /// 导入 Zotero 分类树，并把分类成员关系映射到本地条目
    pub fn import_zotero_collections(
        &mut self,
        collections: &[importer::zotero::ZoteroCollection],
        item_ids_by_source: &HashMap<String, String>,
        cx: &mut Context<Self>,
    ) -> importer::zotero::CollectionImportSummary {
        let summary =
            importer::zotero::apply_collections(&mut self.store, collections, item_ids_by_source);
        if summary.groups_created > 0 || summary.groups_updated > 0 {
            self.changed(LibraryEvent::GroupsChanged, cx);
        }
        if summary.memberships_added > 0 {
            self.recompute();
            self.changed(LibraryEvent::ItemsChanged, cx);
        }
        summary
    }

    /// 新建一条空白条目并选中，供尚未导入数据时试用界面
    pub fn create_item(&mut self, cx: &mut Context<Self>) -> String {
        let item = Item::new("未命名文献", ItemType::Other);
        let id = item.id.clone();
        if let Err(err) = self.store.upsert_item(item) {
            eprintln!("新建条目失败: {err}");
        }
        self.reindex_item(&id);
        self.filter = NavFilter::All;
        self.selected_item_id = Some(id.clone());
        self.recompute();
        self.changed(LibraryEvent::ItemsChanged, cx);
        id
    }

    /// 新建分组，返回 (分组 ID, 默认名称) 以便立刻进入重命名状态
    pub fn create_group(
        &mut self,
        kind: GroupKind,
        parent_id: Option<String>,
        cx: &mut Context<Self>,
    ) -> (String, String) {
        let base_name = match kind {
            GroupKind::Subject => "新建学科",
            GroupKind::Collection => "新建分组",
        };
        let name = self.unique_group_name(base_name);
        let group = Group::new(name.clone(), kind, parent_id);
        let id = group.id.clone();
        if let Err(err) = self.store.upsert_group(group) {
            eprintln!("新建分组失败: {err}");
        }
        self.changed(LibraryEvent::GroupsChanged, cx);
        (id, name)
    }

    pub fn rename_group(&mut self, group_id: &str, name: &str, cx: &mut Context<Self>) {
        let Some(mut group) = self.store.groups.get(group_id).cloned() else {
            return;
        };
        let trimmed = name.trim();
        if trimmed.is_empty() || trimmed == group.name {
            return;
        }
        group.name = trimmed.to_string();
        if let Err(err) = self.store.upsert_group(group) {
            eprintln!("重命名分组失败: {err}");
        }
        self.changed(LibraryEvent::GroupsChanged, cx);
    }

    pub fn delete_group(&mut self, group_id: &str, cx: &mut Context<Self>) {
        if let Err(err) = self.store.delete_group(group_id) {
            eprintln!("删除分组失败: {err}");
            return;
        }
        // 当前正停留在被删分组上时，回到全部条目
        if let NavFilter::Group(id) = &self.filter
            && id == group_id
        {
            self.filter = NavFilter::All;
        }
        self.recompute();
        self.changed(LibraryEvent::GroupsChanged, cx);
    }

    /// 把一批条目加入分组（左栏拖拽落点）
    pub fn add_items_to_group(
        &mut self,
        group_id: &str,
        item_ids: &[String],
        cx: &mut Context<Self>,
    ) {
        match self.store.add_items_to_group(group_id, item_ids) {
            Ok(0) => {}
            Ok(_) => {
                self.recompute();
                // 成员变化只需刷新计数与表格，不重建分组树
                self.changed(LibraryEvent::ItemsChanged, cx);
            }
            Err(err) => eprintln!("加入分组失败: {err}"),
        }
    }

    /// 保存详情表单或 JSON 源码修改后的整条文献
    pub fn update_item(&mut self, item: Item, cx: &mut Context<Self>) {
        let item_id = item.id.clone();
        let previous = self.store.items.get(&item_id).cloned();
        let tags_before = previous.as_ref().map(tags::effective_tags);
        if let Err(err) = self.store.upsert_item(item.clone()) {
            eprintln!("保存条目失败: {err}");
            return;
        }
        self.store.flush_tag_index();
        self.reindex_item(&item_id);
        // 标题、年份等字段会影响排序与搜索命中，字段无关的修改不再重建整张列表
        if listing_needs_refresh(previous.as_ref(), &item, &self.filter, &self.search_query) {
            self.recompute();
        }
        self.changed(LibraryEvent::ItemsChanged, cx);
        if tags_before != Some(tags::effective_tags(&item)) {
            self.changed(LibraryEvent::TagsChanged, cx);
        }
    }

    /// 把拖入的文件复制到 storage/<item_id>/ 并绑定到条目
    pub fn attach_file(&mut self, item_id: &str, source: &Path, cx: &mut Context<Self>) -> bool {
        let (role, mime) = if is_pdf(source) {
            ("primary_pdf", "application/pdf")
        } else {
            ("supplement", "application/octet-stream")
        };
        match self.store.attach_managed_file(item_id, source, role, mime) {
            Ok(attachment) => {
                self.reindex_item(item_id);
                self.changed(LibraryEvent::ItemsChanged, cx);
                // PDF 文本抽取放到后台，避免阻塞界面
                if self.store.config.auto_extract_pdf_text {
                    self.spawn_pdf_extraction(item_id, &attachment.id, cx);
                }
                true
            }
            Err(err) => {
                eprintln!("归档附件失败: {err}");
                false
            }
        }
    }

    /// 从浏览器入库只刷新对应条目，保留当前筛选和正在编辑的文献。
    #[cfg(windows)]
    pub fn handle_connector(
        &mut self,
        request: scholarfs_core::connector::LibraryRequest,
        cx: &mut Context<Self>,
    ) {
        if let Some(id) = request.apply(&mut self.store) {
            self.reindex_item(&id);
            self.recompute();
            self.changed(LibraryEvent::ItemsChanged, cx);
        }
    }

    /// 导入引擎落盘：查重合并 + 附件归档，然后重建索引并刷新三栏
    pub fn import_candidates(
        &mut self,
        candidates: Vec<ImportCandidate>,
        cx: &mut Context<Self>,
    ) -> ImportReport {
        let mut report = importer::commit_candidates(&mut self.store, candidates);
        self.rebuild_index();
        if let Some(first) = report.item_ids.first().cloned() {
            self.filter = NavFilter::All;
            self.selected_item_id = Some(first);
        }
        self.recompute();
        self.changed(LibraryEvent::ItemsChanged, cx);
        self.changed(LibraryEvent::TagsChanged, cx);

        if !self.store.config.auto_extract_pdf_text {
            return report;
        }
        // 批量迁移（尤其是 Zotero 数千条）不在导入瞬间自动抽取全部 PDF：
        // pdf-extract 对个别 PDF 会 panic，且数千个后台任务会拖垮界面。
        let pending: Vec<(String, String)> = report
            .item_ids
            .iter()
            .flat_map(|item_id| {
                self.store
                    .items
                    .get(item_id)
                    .map(|item| {
                        item.attachments
                            .iter()
                            .filter(|attachment| {
                                attachment.extracted_text_path.is_none()
                                    && indexer::is_pdf_attachment(attachment)
                            })
                            .map(|attachment| (item_id.clone(), attachment.id.clone()))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default()
            })
            .collect();
        if report.item_ids.len() <= AUTO_PDF_EXTRACT_LIMIT {
            for (item_id, attachment_id) in pending {
                self.spawn_pdf_extraction(&item_id, &attachment_id, cx);
            }
        } else {
            report.pdf_extraction_skipped = pending.len();
        }
        report
    }

    /// 把后台转存结果写回条目并刷新界面
    pub fn apply_localization(
        &mut self,
        results: Vec<LocalizationResult>,
        cx: &mut Context<Self>,
    ) -> LocalizationSummary {
        let summary = self.store.apply_localization(results);
        if summary.localized > 0 {
            self.changed(LibraryEvent::ItemsChanged, cx);
        }
        summary
    }

    /// 外部文件变化后从磁盘重新加载整个库
    pub fn reload_from_disk(&mut self, change: LibraryChange, cx: &mut Context<Self>) {
        if change.is_empty() {
            return;
        }
        let root = self.store.paths.root.clone();
        // 重载后仍然沿用同一份自写入记录，避免监听器丢失过滤能力
        let recent_writes = self.store.recent_writes.clone();
        match LibraryStore::open(&root) {
            Ok(mut store) => {
                store.recent_writes = recent_writes;
                self.store = store;
                if self
                    .selected_item_id
                    .as_ref()
                    .is_some_and(|id| !self.store.items.contains_key(id))
                {
                    self.selected_item_id = None;
                }
                self.rebuild_index();
                self.recompute();
                self.changed(LibraryEvent::ItemsChanged, cx);
                self.changed(LibraryEvent::TagsChanged, cx);
                if change.groups {
                    self.changed(LibraryEvent::GroupsChanged, cx);
                }
            }
            Err(err) => eprintln!("外部变更后重新加载文献库失败: {err}"),
        }
    }

    /// PDF 抽取完成后回填附件路径并刷新索引
    fn record_extracted_text(
        &mut self,
        item_id: &str,
        attachment_id: &str,
        extracted_text_path: &str,
        cx: &mut Context<Self>,
    ) {
        if let Err(err) =
            self.store
                .set_attachment_text_path(item_id, attachment_id, extracted_text_path)
        {
            eprintln!("回填 PDF 文本路径失败: {err}");
            return;
        }
        self.reindex_item(item_id);
        self.changed(LibraryEvent::ItemsChanged, cx);
    }

    fn spawn_pdf_extraction(
        &mut self,
        item_id: &str,
        attachment_id: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(item) = self.store.items.get(item_id) else {
            return;
        };
        let Some(attachment) = item.attachments.iter().find(|a| a.id == attachment_id) else {
            return;
        };
        if attachment.extracted_text_path.is_some() || !indexer::is_pdf_attachment(attachment) {
            return;
        }
        let paths = self.store.paths.clone();
        let pdf = self.store.resolve_attachment_path(attachment);
        let title = item.title.clone();
        let item_id = item_id.to_string();
        let attachment_id = attachment_id.to_string();
        let background_item_id = item_id.clone();

        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    indexer::extract_pdf_to_cache(&paths, &background_item_id, &title, &pdf)
                })
                .await;
            match result {
                Ok(rel_path) => {
                    let _ = this.update(cx, |state, cx| {
                        state.record_extracted_text(&item_id, &attachment_id, &rel_path, cx);
                    });
                }
                Err(err) => eprintln!("PDF 文本抽取失败: {err}"),
            }
        })
        .detach();
    }

    fn rebuild_index(&mut self) {
        let Some(index) = self.index.as_mut() else {
            return;
        };
        if let Err(err) = index.rebuild(&self.store.paths, self.store.items.values()) {
            eprintln!("重建全文索引失败: {err}");
        }
    }

    fn reindex_item(&self, item_id: &str) {
        if let (Some(index), Some(item)) = (self.index.as_ref(), self.store.items.get(item_id))
            && let Err(err) = index.sync_item(&self.store.paths, item)
        {
            eprintln!("更新全文索引失败: {err}");
        }
    }

    fn changed(&mut self, event: LibraryEvent, cx: &mut Context<Self>) {
        cx.emit(event);
        cx.notify();
    }

    fn recompute(&mut self) {
        let existing_items = &self.store.items;
        self.checked_item_ids
            .retain(|id| existing_items.contains_key(id));
        // 当前标签被删空后回到全部条目，避免停在一个不存在的标签上
        let stale_tag = matches!(
            &self.filter,
            NavFilter::Tag(key) if !self.store.tags.contains_key(key)
        );
        if stale_tag {
            self.filter = NavFilter::All;
        }
        let mut ids: Vec<String> = match &self.filter {
            NavFilter::All => self.store.items.keys().cloned().collect(),
            NavFilter::Uncategorized => self.store.uncategorized_item_ids(),
            NavFilter::Analyzed => self
                .store
                .items
                .values()
                .filter(|item| matches!(item.agent_metadata.read_status, ReadStatus::Analyzed))
                .map(|item| item.id.clone())
                .collect(),
            NavFilter::Group(group_id) => self
                .store
                .groups
                .get(group_id)
                .map(|group| {
                    group
                        .item_ids
                        .iter()
                        .filter(|id| self.store.items.contains_key(*id))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default(),
            NavFilter::Tag(key) => self
                .store
                .tags
                .get(key)
                .map(|bucket| bucket.item_ids.iter().cloned().collect())
                .unwrap_or_default(),
        };

        let query = self.search_query.trim().to_lowercase();
        if !query.is_empty() {
            let allowed: HashSet<String> = ids.iter().cloned().collect();
            let mut matched: Vec<String> = ids
                .iter()
                .filter(|id| {
                    self.store
                        .items
                        .get(*id)
                        .is_some_and(|item| matches_query(item, &query))
                })
                .cloned()
                .collect();
            // FTS5 补充 PDF 正文与摘要中的命中，内存匹配负责中文子串等场景
            if let Some(fts_ids) = self
                .index
                .as_ref()
                .and_then(|index| index.search(&query, 5000).ok())
            {
                for id in fts_ids {
                    if allowed.contains(&id) && !matched.contains(&id) {
                        matched.push(id);
                    }
                }
            }
            ids = matched;
        }

        let view = &self.store.config.view;
        let sort_column = view.sort_column.as_str();
        let items = &self.store.items;
        ids.sort_by(|a, b| match (items.get(a), items.get(b)) {
            (Some(left), Some(right)) => {
                let primary = compare_items(left, right, sort_column);
                let primary = if view.sort_ascending {
                    primary
                } else {
                    primary.reverse()
                };
                primary
                    .then_with(|| left.title.cmp(&right.title))
                    .then_with(|| left.id.cmp(&right.id))
            }
            _ => Ordering::Equal,
        });
        self.filtered_item_ids = ids;
    }

    fn unique_group_name(&self, base: &str) -> String {
        let mut candidate = base.to_string();
        let mut suffix = 2;
        while self.store.groups.values().any(|g| g.name == candidate) {
            candidate = format!("{base} {suffix}");
            suffix += 1;
        }
        candidate
    }
}

impl EventEmitter<LibraryEvent> for LibraryState {}

fn is_pdf(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
}

/// 对比刷新前后的条目，返回详情表单中实际发生变化的字段键（用于高亮提示）
fn refreshed_field_keys(before: &Item, after: &Item) -> Vec<String> {
    let mut keys = Vec::new();
    let mut push = |changed: bool, key: &str| {
        if changed {
            keys.push(key.to_string());
        }
    };
    push(before.title != after.title, "title");
    push(before.authors != after.authors, "authors");
    push(before.year != after.year, "year");
    push(before.venue != after.venue, "venue");
    let (left, right) = (&before.publication, &after.publication);
    push(left.volume != right.volume, "volume");
    push(left.issue != right.issue, "issue");
    push(left.pages != right.pages, "pages");
    push(left.publisher != right.publisher, "publisher");
    push(left.place != right.place, "place");
    push(left.edition != right.edition, "edition");
    push(left.language != right.language, "language");
    push(left.issn != right.issn, "issn");
    push(left.isbn != right.isbn, "isbn");
    push(
        left.journal_abbreviation != right.journal_abbreviation,
        "journal_abbreviation",
    );
    push(left.short_title != right.short_title, "short_title");
    push(left.series != right.series, "series");
    push(left.series_number != right.series_number, "series_number");
    push(before.keywords != after.keywords, "keywords");
    push(
        before.identifiers.get("doi") != after.identifiers.get("doi"),
        "doi",
    );
    push(before.abstract_text != after.abstract_text, "abstract");
    keys
}

/// 「第一作者 - 年份 - 标题」作为下载文件名，非法字符由核心库统一清洗
fn pdf_file_stem(item: &Item) -> String {
    let mut parts = Vec::new();
    if let Some(author) = item
        .authors
        .first()
        .map(|author| author.last.trim())
        .filter(|last| !last.is_empty())
    {
        parts.push(author.to_string());
    }
    if let Some(year) = item.year {
        parts.push(year.to_string());
    }
    let title = item.title.trim();
    if !title.is_empty() {
        parts.push(title.to_string());
    }
    if parts.is_empty() {
        item.id.clone()
    } else {
        parts.join(" - ")
    }
}

pub fn matches_query(item: &Item, query: &str) -> bool {
    let contains = |value: &str| value.to_lowercase().contains(query);
    contains(&item.title)
        || contains(&item.venue)
        || contains(&item.citekey)
        || item.keywords.iter().any(|keyword| contains(keyword))
        || item.tags.iter().any(|tag| contains(tag))
        || item
            .authors
            .iter()
            .any(|author| contains(&author.first) || contains(&author.last))
}

/// 条目的外部页面地址：优先使用 url，缺失或格式不可用时退回 DOI 链接
pub fn item_external_url(item: &Item) -> Option<String> {
    if let Some(url) = item
        .identifiers
        .get("url")
        .and_then(|value| normalize_web_url(value))
    {
        return Some(url);
    }
    let doi = item.identifiers.get("doi")?.trim();
    if doi.is_empty() {
        return None;
    }
    let lower = doi.to_ascii_lowercase();
    let doi = ["https://doi.org/", "http://doi.org/", "https://dx.doi.org/", "http://dx.doi.org/", "doi:"]
        .iter()
        .find_map(|prefix| {
            lower
                .starts_with(prefix)
                .then(|| doi[prefix.len()..].trim())
        })
        .unwrap_or(doi);
    if doi.is_empty() {
        None
    } else {
        Some(format!("https://doi.org/{doi}"))
    }
}

/// 规范化可打开的外部网页地址，拒绝空值、含空白的文本和非网页协议
fn normalize_web_url(raw: &str) -> Option<String> {
    let url = raw.trim();
    if url.is_empty() || url.chars().any(char::is_whitespace) {
        return None;
    }
    let lower = url.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Some(url.to_string());
    }
    if url.contains("://") {
        return None;
    }
    if lower.starts_with("www.") {
        return Some(format!("https://{url}"));
    }
    if url.contains('.') && !url.starts_with('\\') && !url.starts_with('/') {
        return Some(format!("https://{url}"));
    }
    None
}

/// 判断条目修改是否需要重建过滤/排序列表。
/// 只有影响排序（标题/年份）、当前标签筛选归属或搜索命中的字段变化时才需要；
/// 摘要、笔记、附件、出版信息等字段的编辑不再触发全量重排。
fn listing_needs_refresh(
    previous: Option<&Item>,
    updated: &Item,
    filter: &NavFilter,
    query: &str,
) -> bool {
    let Some(previous) = previous else {
        return true;
    };
    if previous.title != updated.title || previous.year != updated.year {
        return true;
    }
    if matches!(filter, NavFilter::Analyzed)
        && previous.agent_metadata.read_status != updated.agent_metadata.read_status
    {
        return true;
    }
    if let NavFilter::Tag(key) = filter {
        let contains_tag = |item: &Item| {
            tags::effective_tags(item)
                .iter()
                .any(|tag| tags::normalize_tag(tag) == *key)
        };
        if contains_tag(previous) != contains_tag(updated) {
            return true;
        }
    }
    if query.trim().is_empty() {
        return false;
    }
    // 当前搜索命中的字段（含 FTS 的摘要）变化会影响结果集
    previous.venue != updated.venue
        || previous.citekey != updated.citekey
        || previous.authors != updated.authors
        || previous.abstract_text != updated.abstract_text
        || previous.tags != updated.tags
        || previous.keywords != updated.keywords
}

/// 按中间栏当前选中的排序列比较两条文献；未知列键回落到年份
fn compare_items(left: &Item, right: &Item, column: &str) -> Ordering {
    match column {
        "title" => left.title.cmp(&right.title),
        "first_author" => first_author_sort_key(left).cmp(&first_author_sort_key(right)),
        "item_type" => item_type_label(&left.item_type).cmp(item_type_label(&right.item_type)),
        "venue" => left.venue.cmp(&right.venue),
        "attachments" => left.attachments.len().cmp(&right.attachments.len()),
        "read_status" => read_status_rank(&left.agent_metadata.read_status)
            .cmp(&read_status_rank(&right.agent_metadata.read_status)),
        _ => left.year.cmp(&right.year),
    }
}

fn first_author_sort_key(item: &Item) -> String {
    item.authors
        .first()
        .map(|author| format!("{} {}", author.first.trim(), author.last.trim()))
        .unwrap_or_default()
}

fn read_status_rank(status: &ReadStatus) -> u8 {
    match status {
        ReadStatus::Unread => 0,
        ReadStatus::Skimmed => 1,
        ReadStatus::Analyzed => 2,
    }
}

pub fn item_type_label(item_type: &ItemType) -> &'static str {
    match item_type {
        ItemType::JournalArticle => "期刊",
        ItemType::ConferencePaper => "会议",
        ItemType::Preprint => "预印本",
        ItemType::Book => "书籍",
        ItemType::Dataset => "数据集",
        ItemType::Software => "软件",
        ItemType::Report => "报告",
        ItemType::Other => "其他",
    }
}

pub fn read_status_label(status: &ReadStatus) -> &'static str {
    match status {
        ReadStatus::Unread => "未读",
        ReadStatus::Skimmed => "略读",
        ReadStatus::Analyzed => "已解析",
    }
}
