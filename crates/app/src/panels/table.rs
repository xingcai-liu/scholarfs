use gpui_kit::component::{
    ActiveTheme as _, Sizable as _, WindowExt as _,
    button::{Button, DropdownButton},
    input::{Input, InputEvent, InputState},
    menu::{PopupMenu, PopupMenuItem},
    table::{Column, DataTable, TableDelegate, TableEvent, TableState},
};
use gpui_kit::gpui::*;
use gpui_kit::prelude::FluentBuilder as _;
use scholarfs_core::citation::{CitationFormat, CitationStyle};
use scholarfs_core::importer;
use scholarfs_core::models::{Item, ReadStatus};
#[cfg(windows)]
use scholarfs_core::word;
use std::path::{Path, PathBuf};

use crate::state::{
    DraggedItemIds, LibraryEvent, LibraryState, item_external_url, item_type_label,
    read_status_label,
};

/// 中间栏可配置列的键与显示名，顺序即默认列顺序；设置面板与表格共用
pub(crate) const TABLE_COLUMNS: [(&str, &str); 7] = [
    ("item_type", "类型"),
    ("title", "标题"),
    ("first_author", "第一作者"),
    ("year", "年份"),
    ("venue", "期刊 / 来源"),
    ("attachments", "附件"),
    ("read_status", "AI 状态"),
];

/// 中栏：检索栏 + 虚拟滚动条目表
pub struct ItemTablePanel {
    library: Entity<LibraryState>,
    table: Entity<TableState<ItemTableDelegate>>,
    search: Entity<InputState>,
    /// 导入 / 抓取进度与结果提示
    status: Option<SharedString>,
    _subscriptions: [Subscription; 3],
}

impl ItemTablePanel {
    pub fn new(
        library: Entity<LibraryState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| {
            InputState::new(window, cx).placeholder("搜索标题、作者、期刊或关键词")
        });
        let panel = cx.entity().downgrade();
        let table = cx.new(|cx| {
            TableState::new(
                ItemTableDelegate {
                    library: library.clone(),
                    panel,
                },
                window,
                cx,
            )
        });

        let search_events = cx.subscribe_in(
            &search,
            window,
            |this, input, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    let query = input.read(cx).value().to_string();
                    this.library
                        .update(cx, |state, cx| state.set_search_query(query, cx));
                }
            },
        );

        let library_events = cx.subscribe(&library, |this, _, event: &LibraryEvent, cx| {
            if matches!(
                event,
                LibraryEvent::ItemsChanged
                    | LibraryEvent::FilterChanged
                    | LibraryEvent::GroupsChanged
                    | LibraryEvent::CheckedChanged
                    | LibraryEvent::ItemRefreshed { .. }
                    | LibraryEvent::SettingsChanged
            ) {
                this.table.update(cx, |state, cx| state.refresh(cx));
            }
            if let LibraryEvent::PdfFetched { error, .. } = event {
                this.status = Some(match error {
                    Some(err) => format!("获取 PDF 失败：{err}").into(),
                    None => "PDF 已下载并归档为附件".into(),
                });
            }
            cx.notify();
        });

        let table_events = cx.subscribe_in(
            &table,
            window,
            |this, table, event: &TableEvent, _window, cx| {
                if let TableEvent::SelectRow(row) = *event {
                    let item_id = table
                        .read(cx)
                        .delegate()
                        .item_id_at(row, cx)
                        .map(str::to_string);
                    this.library
                        .update(cx, |state, cx| state.select_item(item_id, cx));
                }
            },
        );

        Self {
            library,
            table,
            search,
            status: None,
            _subscriptions: [search_events, library_events, table_events],
        }
    }

    #[cfg(windows)]
    pub fn connector_error(&mut self, err: anyhow::Error, cx: &mut Context<Self>) {
        self.status = Some(format!("浏览器导入不可用，{err:#}").into());
        cx.notify();
    }

    /// 打开系统文件选择框，对话框在后台线程运行，避免阻塞/重入 GPUI 消息循环
    fn start_import_dialog(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let Some(file) = rfd::AsyncFileDialog::new()
                .add_filter("文献数据", &["ris", "bib", "bibtex"])
                .set_title("导入 RIS / BibTeX 文件")
                .pick_file()
                .await
            else {
                return;
            };
            let path = file.path().to_path_buf();
            let _ = this.update(cx, |this, cx| this.import_file(path, cx));
        })
        .detach();
    }

    fn import_file(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.status = Some(format!("正在解析 {}…", path.display()).into());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { importer::parse_file(&path) })
                .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(candidates) => {
                        let count = candidates.len();
                        let report = this
                            .library
                            .update(cx, |state, cx| state.import_candidates(candidates, cx));
                        this.status =
                            Some(import_status(format!("解析 {count} 条"), &report).into());
                    }
                    Err(err) => this.status = Some(format!("解析失败：{err}").into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 选择 Zotero 数据目录下的 zotero.sqlite，只读迁移到当前库
    fn start_zotero_dialog(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let Some(file) = rfd::AsyncFileDialog::new()
                .add_filter("Zotero 数据库", &["sqlite"])
                .set_title("选择 Zotero 数据目录中的 zotero.sqlite")
                .pick_file()
                .await
            else {
                return;
            };
            let Some(data_dir) = file.path().parent().map(Path::to_path_buf) else {
                return;
            };
            let _ = this.update(cx, |this, cx| this.migrate_zotero(data_dir, cx));
        })
        .detach();
    }

    fn migrate_zotero(&mut self, data_dir: PathBuf, cx: &mut Context<Self>) {
        self.status = Some("正在读取 Zotero 数据库…".into());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let candidates =
                        scholarfs_core::importer::zotero::read_zotero(&data_dir)?;
                    // 分类读取失败不应影响文献本体迁移
                    let collections =
                        scholarfs_core::importer::zotero::read_zotero_collections(&data_dir)
                            .unwrap_or_default();
                    Ok::<_, anyhow::Error>((candidates, collections))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok((candidates, collections)) => {
                        let count = candidates.len();
                        let report = this
                            .library
                            .update(cx, |state, cx| state.import_candidates(candidates, cx));
                        let collection_summary = this.library.update(cx, |state, cx| {
                            state.import_zotero_collections(
                                &collections,
                                &report.item_ids_by_source,
                                cx,
                            )
                        });
                        let mut text = import_status(format!("Zotero {count} 条"), &report);
                        if collection_summary.groups_created > 0
                            || collection_summary.memberships_added > 0
                        {
                            text.push_str(&format!(
                                "；分组 {} 个、归类 {} 条",
                                collection_summary.groups_created,
                                collection_summary.memberships_added
                            ));
                        }
                        this.status = Some(text.into());
                    }
                    Err(err) => this.status = Some(format!("Zotero 迁移失败：{err}").into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 批量操作目标：右键行时优先使用包含该行的勾选集合，否则只作用于该行
    fn action_ids(&self, row_id: Option<String>, cx: &App) -> Vec<String> {
        match row_id {
            Some(row_id) => {
                let state = self.library.read(cx);
                if state.checked_item_ids.len() > 1
                    && state.checked_item_ids.iter().any(|id| id == &row_id)
                {
                    state.checked_item_ids.clone()
                } else {
                    vec![row_id]
                }
            }
            None => self.library.read(cx).checked_or_selected_item_ids(),
        }
    }

    /// 复制勾选/当前条目的指定格式引文
    fn copy_citation_for(
        &mut self,
        row_id: Option<String>,
        format: CitationStyle,
        cx: &mut Context<Self>,
    ) {
        let ids = self.action_ids(row_id, cx);
        if ids.is_empty() {
            self.status = Some("请先勾选或选中至少一条文献".into());
            cx.notify();
            return;
        }
        let text = {
            let state = self.library.read(cx);
            let items: Vec<&Item> = ids
                .iter()
                .filter_map(|id| state.store.items.get(id))
                .collect();
            format.format_items(&items)
        };
        if text.is_empty() {
            self.status = Some("没有可复制的文献".into());
            cx.notify();
            return;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.status = Some(format!("已复制 {} 条 {} 引文", ids.len(), format.label).into());
        cx.notify();
    }

    /// 使用「设置」中的默认引文格式复制（菜单项与 Ctrl+Shift+C 共用）
    pub fn copy_default_citation(&mut self, cx: &mut Context<Self>) {
        let format = self.library.read(cx).default_citation_style();
        self.copy_citation_for(None, format, cx);
    }

    /// 从默认浏览器打开条目的 URL；没有有效 URL 时退回 DOI 链接
    fn open_link_for(&mut self, row_id: Option<String>, cx: &mut Context<Self>) {
        let target_id = row_id.or_else(|| {
            let state = self.library.read(cx);
            state
                .selected_item_id
                .clone()
                .or_else(|| state.checked_item_ids.first().cloned())
        });
        let Some(target_id) = target_id else {
            self.status = Some("请先选中一条文献".into());
            cx.notify();
            return;
        };
        let url = {
            let state = self.library.read(cx);
            state
                .store
                .items
                .get(&target_id)
                .and_then(item_external_url)
        };
        let Some(url) = url else {
            self.status = Some("该条目没有可打开的 URL 或 DOI".into());
            cx.notify();
            return;
        };
        cx.open_url(&url);
        self.status = Some(format!("已在默认浏览器打开：{url}").into());
        cx.notify();
    }

    /// 把勾选/当前条目写入对应格式的文件；没有勾选也没有选中时导出全部可见条目
    fn export_citation_for(
        &mut self,
        row_id: Option<String>,
        format: CitationStyle,
        cx: &mut Context<Self>,
    ) {
        let mut ids = self.action_ids(row_id, cx);
        let mut scope = "选中";
        if ids.is_empty() {
            ids = self.library.read(cx).filtered_item_ids.clone();
            scope = "全部";
        }
        if ids.is_empty() {
            self.status = Some("当前没有可导出的文献".into());
            cx.notify();
            return;
        }
        let count = ids.len();
        let text = {
            let state = self.library.read(cx);
            let items: Vec<&Item> = ids
                .iter()
                .filter_map(|id| state.store.items.get(id))
                .collect();
            format.format_items(&items)
        };
        if text.is_empty() {
            self.status = Some("没有可导出的文献".into());
            cx.notify();
            return;
        }

        let extension = format.file_extension.clone();
        let label = format.file_label.clone();
        let format_label = format.label.clone();
        self.status = Some(format!("正在导出 {count} 条 {format_label}…").into());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let Some(file) = rfd::AsyncFileDialog::new()
                .add_filter(label, &[extension.as_str()])
                .set_file_name(format!("scholarfs-export.{extension}"))
                .set_title("导出引文文件")
                .save_file()
                .await
            else {
                return;
            };
            let path = file.path().to_path_buf();
            let target = path.clone();
            let result = cx
                .background_executor()
                .spawn(async move { std::fs::write(&target, text) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.status = Some(match result {
                    Ok(()) => format!(
                        "已将{scope} {count} 条 {format_label} 导出到 {}",
                        path.display()
                    ),
                    Err(err) => format!("导出失败：{err}"),
                }
                .into());
                cx.notify();
            });
        })
        .detach();
    }

    fn confirm_delete_for(
        &mut self,
        row_id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ids = self.action_ids(row_id, cx);
        if ids.is_empty() {
            self.status = Some("请先勾选或选中要删除的文献".into());
            cx.notify();
            return;
        }
        let count = ids.len();
        let panel = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let ids = ids.clone();
            let panel = panel.clone();
            alert
                .title("删除条目")
                .description(SharedString::from(format!(
                    "将删除 {count} 条文献、全文索引和当前存储目录下的托管附件。\
                     其他目录中的文件不受影响。此操作不可撤销。"
                )))
                .show_cancel(true)
                .on_ok(move |_, _, cx| {
                    let ids = ids.clone();
                    let _ = panel.update(cx, |this, cx| {
                        let deleted =
                            this.library
                                .update(cx, |state, cx| state.delete_items(&ids, cx));
                        this.status =
                            Some(format!("已删除 {deleted} 条文献").into());
                        cx.notify();
                    });
                    true
                })
        });
    }

    fn confirm_merge_for(
        &mut self,
        row_id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ids = self.action_ids(row_id.clone(), cx);
        if ids.len() < 2 {
            self.status = Some("合并至少需要勾选两条文献".into());
            cx.notify();
            return;
        }
        let primary = row_id
            .filter(|row_id| ids.iter().any(|id| id == row_id))
            .unwrap_or_else(|| ids[0].clone());
        let others: Vec<String> = ids
            .iter()
            .filter(|id| id.as_str() != primary)
            .cloned()
            .collect();
        let primary_title = self
            .library
            .read(cx)
            .store
            .items
            .get(&primary)
            .map(|item| item.title.clone())
            .unwrap_or_default();
        let panel = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let primary = primary.clone();
            let others = others.clone();
            let panel = panel.clone();
            alert
                .title("合并条目")
                .description(SharedString::from(format!(
                    "将把 {} 条文献合并到「{}」，其余条目及其重复信息会被删除。",
                    others.len() + 1,
                    primary_title
                )))
                .show_cancel(true)
                .on_ok(move |_, _, cx| {
                    let primary = primary.clone();
                    let others = others.clone();
                    let _ = panel.update(cx, |this, cx| {
                        match this.library.update(cx, |state, cx| {
                            state.merge_selected_items(&primary, &others, cx)
                        }) {
                            Ok(merged) => {
                                this.status =
                                    Some(format!("已合并 {merged} 条文献").into());
                            }
                            Err(err) => {
                                this.status = Some(format!("合并失败：{err}").into());
                            }
                        }
                        cx.notify();
                    });
                    true
                })
        });
    }

    /// 按条目的 DOI / arXiv 编号抓取并补齐缺失字段
    fn refresh_doi_for(&mut self, row_id: Option<String>, cx: &mut Context<Self>) {
        let ids = self.action_ids(row_id, cx);
        if ids.len() != 1 {
            self.status = Some("按 DOI 更新一次只能处理一条文献".into());
            cx.notify();
            return;
        }
        let item_id = ids[0].clone();
        let identifier = {
            let state = self.library.read(cx);
            state.store.items.get(&item_id).and_then(|item| {
                item.identifiers
                    .get("doi")
                    .or_else(|| item.identifiers.get("arxiv"))
                    .cloned()
            })
        };
        let Some(identifier) = identifier else {
            self.status = Some("该条目没有 DOI / arXiv 编号".into());
            cx.notify();
            return;
        };

        self.status = Some(format!("正在按 {identifier} 更新字段…").into());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let fetch_input = identifier.clone();
            let result = cx
                .background_executor()
                .spawn(async move { importer::remote::fetch_identifier(&fetch_input) })
                .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(candidate) => {
                        let changed = this.library.update(cx, |state, cx| {
                            state.apply_refreshed_candidate(&item_id, &candidate, cx)
                        });
                        this.status = Some(
                            if changed {
                                format!("已根据 {identifier} 更新缺失字段（详情面板高亮变化项）")
                            } else {
                                "字段已是最新，无需更新".to_string()
                            }
                            .into(),
                        );
                    }
                    Err(err) => {
                        this.status = Some(format!("按 DOI 更新失败：{err}").into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 按 DOI / arXiv 获取 PDF 并归档到条目附件
    fn fetch_pdf_for(&mut self, row_id: Option<String>, cx: &mut Context<Self>) {
        let ids = self.action_ids(row_id, cx);
        if ids.len() != 1 {
            self.status = Some("获取 PDF 一次只能处理一条文献".into());
            cx.notify();
            return;
        }
        let item_id = ids[0].clone();
        match self
            .library
            .update(cx, |state, cx| state.fetch_pdf(&item_id, cx))
        {
            Ok(()) => self.status = Some("正在获取 PDF…".into()),
            Err(message) => self.status = Some(message.into()),
        }
        cx.notify();
    }

    /// 转存勾选/当前条目的链接附件
    fn localize_for(&mut self, row_id: Option<String>, cx: &mut Context<Self>) {
        let ids = self.action_ids(row_id, cx);
        if ids.is_empty() {
            self.status = Some("请先勾选或选中文献".into());
            cx.notify();
            return;
        }
        self.start_localization(ids, "选中条目", cx);
    }

    /// 在系统文件管理器中打开指定条目的附件存储目录
    fn open_storage_for(&mut self, item_id: String, cx: &mut Context<Self>) {
        let dir = self
            .library
            .read(cx)
            .store
            .paths
            .storage
            .join(&item_id);
        let _ = std::fs::create_dir_all(&dir);
        super::open_path(&dir);
        self.status = Some(format!("已打开附件目录：{}", dir.display()).into());
        cx.notify();
    }

    /// 把全库所有链接附件转存到 storage/<item_id>/
    fn localize_all(&mut self, cx: &mut Context<Self>) {
        let item_ids: Vec<String> = self.library.read(cx).store.items.keys().cloned().collect();
        self.start_localization(item_ids, "全部条目", cx);
    }

    /// 后台分批复制，界面线程只负责进度与最终写回，避免大附件把窗口卡死
    fn start_localization(
        &mut self,
        item_ids: Vec<String>,
        scope: &'static str,
        cx: &mut Context<Self>,
    ) {
        let (paths, jobs) = {
            let state = self.library.read(cx);
            (
                state.store.paths.clone(),
                state.store.localization_jobs(&item_ids),
            )
        };
        if jobs.is_empty() {
            self.status = Some(format!("{scope}没有需要转存的链接附件").into());
            cx.notify();
            return;
        }

        let total = jobs.len();
        self.status = Some(format!("正在转存{scope}的 {total} 个链接附件…").into());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let mut results = Vec::with_capacity(total);
            for chunk in jobs.chunks(20) {
                let chunk = chunk.to_vec();
                let paths = paths.clone();
                let part = cx
                    .background_executor()
                    .spawn(async move { scholarfs_core::store::localize_files(&paths, chunk) })
                    .await;
                results.extend(part);
                let done = results.len();
                let _ = this.update(cx, |this, cx| {
                    this.status = Some(format!("正在转存附件 {done}/{total}…").into());
                    cx.notify();
                });
            }
            let _ = this.update(cx, |this, cx| {
                let summary = this
                    .library
                    .update(cx, |state, cx| state.apply_localization(results, cx));
                this.status = Some(summary.status_text().into());
                cx.notify();
            });
        })
        .detach();
    }

    /// 从剪贴板读取 DOI / arXiv 编号，后台抓取 Crossref 或 arXiv 元数据
    fn fetch_from_clipboard(&mut self, cx: &mut Context<Self>) {
        let text = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap_or_default()
            .trim()
            .to_string();
        if text.is_empty() {
            self.status = Some("剪贴板中没有 DOI / arXiv 编号".into());
            cx.notify();
            return;
        }
        self.status = Some(format!("正在抓取 {text}…").into());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let input = text.clone();
            let result = cx
                .background_executor()
                .spawn(async move { importer::remote::fetch_identifier(&input) })
                .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(candidate) => {
                        let report = this.library.update(cx, |state, cx| {
                            state.import_candidates(vec![candidate], cx)
                        });
                        this.status = Some(format!("抓取成功：{}", report.summary()).into());
                    }
                    Err(err) => this.status = Some(format!("抓取失败：{err}").into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 把勾选/当前条目作为一条文内引文插入 Word（或 WPS 文字）光标处
    #[cfg(windows)]
    fn insert_into_word(&mut self, cx: &mut Context<Self>) {
        let ids = self.library.read(cx).checked_or_selected_item_ids();
        if ids.is_empty() {
            self.status = Some("请先勾选或选中至少一条文献".into());
            cx.notify();
            return;
        }
        let style = self.library.read(cx).default_citation_style();
        if !style.supports_in_text() {
            self.status = Some(
                format!(
                    "{} 是整库交换格式，没有文内引文；请先在「设置」中改用 APA、GB/T 7714 等格式",
                    style.label
                )
                .into(),
            );
            cx.notify();
            return;
        }
        let extra = ids.clone();
        self.run_word_task(
            format!(
                "正在连接 Word / WPS 文字，插入 {} 条 {} 引文…",
                ids.len(),
                style.label
            ),
            WordAction::Insert(ids.len()),
            extra,
            move |style, items| word::insert_citations(style, &ids, items),
            cx,
        );
    }

    /// 按当前默认格式重算全文引用编号并刷新文献列表
    #[cfg(windows)]
    fn refresh_word_document(&mut self, cx: &mut Context<Self>) {
        self.run_word_task(
            "正在更新 Word 中的引用与文献列表…".to_string(),
            WordAction::Refresh,
            Vec::new(),
            word::refresh,
            cx,
        );
    }

    /// 在文末生成文献列表（已存在时只更新）
    #[cfg(windows)]
    fn insert_word_bibliography(&mut self, cx: &mut Context<Self>) {
        self.run_word_task(
            "正在生成 Word 文献列表…".to_string(),
            WordAction::Bibliography,
            Vec::new(),
            word::insert_bibliography,
            cx,
        );
    }

    /// 先读文档里已引用的条目，再连同 `extra_ids` 一起取快照交给后台执行，
    /// 避免每次操作都克隆整个文献库。
    #[cfg(windows)]
    fn run_word_task<F>(
        &mut self,
        pending: String,
        action: WordAction,
        extra_ids: Vec<String>,
        task: F,
        cx: &mut Context<Self>,
    ) where
        F: FnOnce(&CitationStyle, &[Item]) -> anyhow::Result<word::WordOutcome> + Send + 'static,
    {
        self.status = Some(pending.into());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let inspection = cx
                .background_executor()
                .spawn(async { word::inspect() })
                .await;
            let inspection = match inspection {
                Ok(info) => info,
                Err(err) => {
                    let _ = this.update(cx, |this, cx| {
                        this.status = Some(word_error(&err).into());
                        cx.notify();
                    });
                    return;
                }
            };
            let prepared = this.update(cx, |this, cx| {
                let style = this.library.read(cx).default_citation_style();
                let ids = inspection
                    .cited_ids
                    .iter()
                    .chain(extra_ids.iter())
                    .cloned()
                    .collect::<Vec<_>>();
                (style, this.snapshot_items(cx, ids))
            });
            let Ok((style, known)) = prepared else {
                return;
            };
            let outcome = cx
                .background_executor()
                .spawn(async move { task(&style, &known) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.status = Some(match outcome {
                    Ok(outcome) => word_success(action, &outcome),
                    Err(err) => word_error(&err),
                }
                .into());
                cx.notify();
            });
        })
        .detach();
    }

    /// 只克隆指定条目，供后台 Word 操作按 ID 渲染引用
    #[cfg(windows)]
    fn snapshot_items(&self, cx: &App, ids: impl IntoIterator<Item = String>) -> Vec<Item> {
        let state = self.library.read(cx);
        let mut seen = std::collections::HashSet::new();
        let mut snapshot = Vec::new();
        for id in ids {
            if !seen.insert(id.clone()) {
                continue;
            }
            if let Some(item) = state.store.items.get(&id) {
                snapshot.push(item.clone());
            }
        }
        snapshot
    }
}

/// 后台 Word 操作失败时统一前缀，便于区分普通错误
#[cfg(windows)]
fn word_error(err: &anyhow::Error) -> String {
    format!("Word 联动失败：{err:#}")
}

/// Word 菜单的三个命令，决定完成提示的措辞
#[cfg(windows)]
#[derive(Clone, Copy)]
enum WordAction {
    /// 插入若干条文献的引文
    Insert(usize),
    /// 重算编号并刷新引用
    Refresh,
    /// 生成或更新文末文献列表
    Bibliography,
}

/// 成功提示：引用数量、文献列表数量与缺失条目
#[cfg(windows)]
fn word_success(action: WordAction, outcome: &word::WordOutcome) -> String {
    let mut text = match action {
        WordAction::Insert(count) => format!(
            "已在{}中插入 {count} 条文献的引文",
            outcome.application
        ),
        WordAction::Refresh => format!(
            "已在{}中更新 {} 处引用",
            outcome.application, outcome.citations
        ),
        WordAction::Bibliography => format!("已在{}中生成文献列表", outcome.application),
    };
    if outcome.bibliography > 0 && !matches!(action, WordAction::Bibliography) {
        text.push_str(&format!("、更新 {} 个文献列表", outcome.bibliography));
    }
    if outcome.missing > 0 {
        text.push_str(&format!(
            "；有 {} 条文献已不在库中，对应位置显示为占位文本",
            outcome.missing
        ));
    }
    text
}

/// 工具栏上的 Word 入口：点击默认插入引文，其余操作收进下拉菜单
#[cfg(windows)]
fn word_toolbar_button(panel: WeakEntity<ItemTablePanel>) -> AnyElement {
    let insert_panel = panel.clone();
    let refresh_panel = panel;
    DropdownButton::new("word-menu")
        .small()
        .button(
            Button::new("word-button")
                .small()
                .label("Word")
                .on_click(move |_, _, cx| {
                    let _ = insert_panel.update(cx, |this, cx| this.insert_into_word(cx));
                }),
        )
        .dropdown_menu(move |menu, _window, _cx| {
            let bibliography_panel = refresh_panel.clone();
            let update_panel = refresh_panel.clone();
            menu.item(
                PopupMenuItem::new("更新引用与文献列表").on_click(move |_, _, cx| {
                    let _ = update_panel.update(cx, |this, cx| this.refresh_word_document(cx));
                }),
            )
            .item(
                PopupMenuItem::new("插入文献列表").on_click(move |_, _, cx| {
                    let _ = bibliography_panel
                        .update(cx, |this, cx| this.insert_word_bibliography(cx));
                }),
            )
        })
        .into_any_element()
}

#[cfg(not(windows))]
fn word_toolbar_button(_panel: WeakEntity<ItemTablePanel>) -> AnyElement {
    div().into_any_element()
}

impl Render for ItemTablePanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.library.read(cx).filtered_item_ids.len();
        let library = self.library.clone();
        let default_format = self.library.read(cx).default_citation_style();
        let panel = cx.entity().downgrade();
        let status = self.status.clone().unwrap_or_else(|| {
            "支持导入 RIS / BibTeX、Zotero 数据库，从剪贴板抓取 DOI / arXiv，或把 PDF 拖到条目行作为附件"
                .into()
        });

        let import_panel = panel.clone();
        let zotero_panel = panel.clone();
        let doi_panel = panel.clone();
        let doi_menu_panel = panel.clone();
        let actions_panel = panel.clone();
        let word_panel = panel.clone();
        let checked_count = self.library.read(cx).checked_item_ids.len();
        let count_label = if checked_count > 0 {
            format!("{count} 条 · 已选 {checked_count}")
        } else {
            format!("{count} 条")
        };

        div()
            .flex()
            .flex_col()
            .flex_1()
            .h_full()
            .min_w_0()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(48.0))
                    .px_3()
                    .border_b_1()
                    .border_color(rgb(0xe2e2e5))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.search).small().cleanable(true)),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(0x8a8a90))
                            .child(count_label.clone()),
                    )
                    .child(Button::new("new-item").small().label("新建").on_click(
                        move |_, _, cx| {
                            library.update(cx, |state, cx| {
                                state.create_item(cx);
                            });
                        },
                    ))
                    .child(
                        // 导入入口：直接点击默认按剪贴板 DOI / arXiv 抓取，其余方式收进下拉菜单
                        DropdownButton::new("import-menu")
                            .small()
                            .button(
                                Button::new("import-button")
                                    .small()
                                    .label("导入")
                                    .on_click(move |_, _, cx| {
                                        let _ = doi_panel
                                            .update(cx, |this, cx| this.fetch_from_clipboard(cx));
                                    }),
                            )
                            .dropdown_menu(move |menu, _window, _cx| {
                                let file_panel = import_panel.clone();
                                let zotero_items_panel = zotero_panel.clone();
                                let doi_items_panel = doi_menu_panel.clone();
                                menu.item(
                                    PopupMenuItem::new("从文件导入（RIS / BibTeX）").on_click(
                                        move |_, _, cx| {
                                            let _ = file_panel.update(cx, |this, cx| {
                                                this.start_import_dialog(cx)
                                            });
                                        },
                                    ),
                                )
                                .item(
                                    PopupMenuItem::new("从 Zotero 导入").on_click(
                                        move |_, _, cx| {
                                            let _ = zotero_items_panel.update(cx, |this, cx| {
                                                this.start_zotero_dialog(cx)
                                            });
                                        },
                                    ),
                                )
                                .item(
                                    PopupMenuItem::new("从剪贴板抓取 DOI / arXiv").on_click(
                                        move |_, _, cx| {
                                            let _ = doi_items_panel.update(cx, |this, cx| {
                                                this.fetch_from_clipboard(cx)
                                            });
                                        },
                                    ),
                                )
                            }),
                    )
                    .child(
                        DropdownButton::new("item-actions")
                            .button(Button::new("item-actions-button").small().label("操作"))
                            .dropdown_menu(move |menu, _window, _cx| {
                                build_item_action_menu(
                                    menu,
                                    &actions_panel,
                                    None,
                                    default_format.clone(),
                                )
                            }),
                    )
                    .child(word_toolbar_button(word_panel)),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .p_2()
                    .child(DataTable::new(&self.table).stripe(true)),
            )
            .child(
                div()
                    .h(px(24.0))
                    .px_3()
                    .flex()
                    .items_center()
                    .border_t_1()
                    .border_color(rgb(0xe8e8ea))
                    .text_xs()
                    .text_color(rgb(0x8a8a90))
                    .child(status),
            )
    }
}

pub struct ItemTableDelegate {
    library: Entity<LibraryState>,
    panel: WeakEntity<ItemTablePanel>,
}

/// 导入结果提示：批量导入时说明 PDF 全文抽取被延后，避免用户以为功能失效
fn import_status(prefix: String, report: &importer::ImportReport) -> String {
    let mut text = format!("{prefix}：{}", report.summary());
    if report.pdf_extraction_skipped > 0 {
        text.push_str(&format!(
            "；批量导入已跳过 {} 个 PDF 全文抽取",
            report.pdf_extraction_skipped
        ));
    }
    text
}

/// 工具栏「操作」下拉与表格右键菜单共用同一套条目操作
fn build_item_action_menu(
    mut menu: PopupMenu,
    panel: &WeakEntity<ItemTablePanel>,
    row_id: Option<String>,
    default_format: CitationStyle,
) -> PopupMenu {
    let open_panel = panel.clone();
    let open_row = row_id.clone();
    menu = menu.item(
        PopupMenuItem::new("打开链接（URL / DOI）").on_click(move |_, _, cx| {
            let _ = open_panel.update(cx, |this, cx| {
                this.open_link_for(open_row.clone(), cx)
            });
        }),
    );

    let copy_panel = panel.clone();
    let copy_row = row_id.clone();
    menu = menu.item(
        PopupMenuItem::new(format!(
            "复制引文（{}）\u{2003}Ctrl+Shift+C",
            default_format.label
        ))
        .on_click(move |_, _, cx| {
            let _ = copy_panel.update(cx, |this, cx| {
                this.copy_citation_for(copy_row.clone(), default_format.clone(), cx)
            });
        }),
    );

    menu = menu.separator();
    for (label, format) in [
        ("导出为 BibTeX (.bib)", CitationFormat::BibTeX),
        ("导出为 RIS (.ris)", CitationFormat::Ris),
    ] {
        let style = CitationStyle::builtin(format);
        let export_panel = panel.clone();
        let export_row = row_id.clone();
        menu = menu.item(
            PopupMenuItem::new(label).on_click(move |_, _, cx| {
                let _ = export_panel.update(cx, |this, cx| {
                    this.export_citation_for(export_row.clone(), style.clone(), cx)
                });
            }),
        );
    }

    menu = menu.separator();
    let merge_panel = panel.clone();
    let merge_row = row_id.clone();
    menu = menu.item(
        PopupMenuItem::new("合并选中条目").on_click(move |_, window, cx| {
            let _ = merge_panel.update(cx, |this, cx| {
                this.confirm_merge_for(merge_row.clone(), window, cx)
            });
        }),
    );
    let delete_panel = panel.clone();
    let delete_row = row_id.clone();
    menu = menu.item(
        PopupMenuItem::new("删除选中条目").on_click(move |_, window, cx| {
            let _ = delete_panel.update(cx, |this, cx| {
                this.confirm_delete_for(delete_row.clone(), window, cx)
            });
        }),
    );
    let refresh_panel = panel.clone();
    let refresh_row = row_id.clone();
    menu = menu.item(
        PopupMenuItem::new("按 DOI 更新字段").on_click(move |_, _, cx| {
            let _ = refresh_panel.update(cx, |this, cx| {
                this.refresh_doi_for(refresh_row.clone(), cx)
            });
        }),
    );
    let pdf_panel = panel.clone();
    let pdf_row = row_id.clone();
    menu = menu.item(
        PopupMenuItem::new("获取 PDF").on_click(move |_, _, cx| {
            let _ = pdf_panel.update(cx, |this, cx| this.fetch_pdf_for(pdf_row.clone(), cx));
        }),
    );

    menu = menu.separator();
    let localize_panel = panel.clone();
    let localize_row = row_id.clone();
    menu = menu.item(
        PopupMenuItem::new("转存选中附件到 storage").on_click(move |_, _, cx| {
            let _ = localize_panel.update(cx, |this, cx| {
                this.localize_for(localize_row.clone(), cx)
            });
        }),
    );
    if let Some(storage_row) = row_id {
        let storage_panel = panel.clone();
        menu = menu.item(
            PopupMenuItem::new("打开选中附件目录").on_click(move |_, _, cx| {
                let _ = storage_panel.update(cx, |this, cx| {
                    this.open_storage_for(storage_row.clone(), cx)
                });
            }),
        );
    }    
    let localize_all_panel = panel.clone();
    menu = menu.item(
        PopupMenuItem::new("转存全部链接附件").on_click(move |_, _, cx| {
            let _ = localize_all_panel.update(cx, |this, cx| this.localize_all(cx));
        }),
    );

    menu
}

impl ItemTableDelegate {
    fn item_id_at<'a>(&self, row_ix: usize, cx: &'a App) -> Option<&'a str> {
        self.library
            .read(cx)
            .filtered_item_ids
            .get(row_ix)
            .map(String::as_str)
    }

    fn item_at<'a>(&self, row_ix: usize, cx: &'a App) -> Option<&'a Item> {
        let state = self.library.read(cx);
        state
            .filtered_item_ids
            .get(row_ix)
            .and_then(|id| state.store.items.get(id))
    }

    /// 按设置中的列配置过滤并保持默认列顺序；没有有效配置时显示全部列
    fn visible_columns(&self, cx: &App) -> Vec<(&'static str, &'static str)> {
        let state = self.library.read(cx);
        let configured = &state.store.config.view.visible_columns;
        let columns: Vec<_> = TABLE_COLUMNS
            .iter()
            .copied()
            .filter(|(key, _)| configured.iter().any(|item| item == key))
            .collect();
        if columns.is_empty() {
            TABLE_COLUMNS.to_vec()
        } else {
            columns
        }
    }
}

impl TableDelegate for ItemTableDelegate {
    fn columns_count(&self, cx: &App) -> usize {
        self.visible_columns(cx).len()
    }

    fn rows_count(&self, cx: &App) -> usize {
        self.library.read(cx).filtered_item_ids.len()
    }

    fn column(&self, col_ix: usize, cx: &App) -> Column {
        let key = self
            .visible_columns(cx)
            .get(col_ix)
            .map(|(key, _)| *key)
            .unwrap_or("title");
        match key {
            "item_type" => Column::new("item_type", "类型").width(px(84.0)),
            "title" => Column::new("title", "标题").width(px(360.0)),
            "first_author" => Column::new("first_author", "第一作者").width(px(110.0)),
            "year" => Column::new("year", "年份").width(px(64.0)).text_right(),
            "venue" => Column::new("venue", "期刊 / 来源").width(px(160.0)),
            "attachments" => Column::new("attachments", "附件")
                .width(px(56.0))
                .text_center(),
            _ => Column::new("read_status", "AI 状态").width(px(84.0)),
        }
    }

    fn render_th(
        &mut self,
        col_ix: usize,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let visible_columns = self.visible_columns(cx);
        let (key, label) = visible_columns
            .get(col_ix)
            .copied()
            .unwrap_or(("title", "标题"));
        let (active, ascending) = {
            let state = self.library.read(cx);
            let view = &state.store.config.view;
            (view.sort_column == key, view.sort_ascending)
        };
        let library = self.library.clone();
        let sort_key = key.to_string();
        let is_right = key == "year";
        let is_center = key == "attachments";

        div()
            .id(("col-sort", col_ix))
            .w_full()
            .h_full()
            .flex()
            .items_center()
            .gap_1()
            .cursor_pointer()
            .hover(|style| style.text_color(rgb(0x2f6feb)))
            .when(is_right, |this| this.justify_end())
            .when(is_center, |this| this.justify_center())
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                library.update(cx, |state, cx| state.toggle_sort_column(&sort_key, cx));
            })
            .child(div().when(active, |this| this.text_color(rgb(0x2f6feb))).child(label))
            .when(active, |this| {
                this.child(
                    div()
                        .text_xs()
                        .text_color(rgb(0x2f6feb))
                        .child(if ascending { "▲" } else { "▼" }),
                )
            })
    }

    fn render_tr(
        &mut self,
        row_ix: usize,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> Stateful<Div> {
        let (ids, item_id, label, checked) = {
            let Some(item) = self.item_at(row_ix, cx) else {
                return div().id(("item-row", row_ix));
            };
            let checked = self
                .library
                .read(cx)
                .checked_item_ids
                .iter()
                .any(|id| id == &item.id);
            (
                vec![item.id.clone()],
                item.id.clone(),
                SharedString::from(item.title.clone()),
                checked,
            )
        };

        // 从资源管理器拖入 PDF：复制到该条目的 storage/<item_id>/ 并挂为附件
        let library = self.library.clone();
        let panel = self.panel.clone();
        let drop_item_id = item_id.clone();
        div()
            .id(("item-row", row_ix))
            .when(checked, |this| this.bg(rgb(0xeef4ff)))
            .drag_over::<ExternalPaths>(|style, _, _, _| style.bg(rgb(0xeef4ff)))
            .on_drop::<ExternalPaths>(move |paths, _, cx| {
                let mut attached = 0usize;
                let mut skipped = 0usize;
                for path in paths.paths() {
                    if !path.is_file() {
                        continue;
                    }
                    if !is_pdf_path(path) {
                        skipped += 1;
                        continue;
                    }
                    if library.update(cx, |state, cx| {
                        state.attach_file(&drop_item_id, path, cx)
                    }) {
                        attached += 1;
                    }
                }
                let status = match (attached, skipped) {
                    (0, 0) => None,
                    (0, _) => Some("仅支持拖入 PDF 文件".to_string()),
                    (count, 0) => Some(format!("已添加 {count} 个 PDF 附件")),
                    (count, skipped) => Some(format!(
                        "已添加 {count} 个 PDF 附件，忽略 {skipped} 个非 PDF 文件"
                    )),
                };
                if let Some(status) = status {
                    let _ = panel.update(cx, |this, cx| {
                        this.status = Some(status.into());
                        cx.notify();
                    });
                }
            })
            .on_drag(
                DraggedItemIds(ids),
                move |_, _, _, cx| cx.new(|_| DragPreview { label: label.clone() }),
            )
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let Some(item) = self.item_at(row_ix, cx) else {
            return div().into_any_element();
        };
        let visible_columns = self.visible_columns(cx);
        let column_key = visible_columns
            .get(col_ix)
            .map(|(key, _)| *key)
            .unwrap_or("title");
        let has_type_column = visible_columns
            .iter()
            .any(|(key, _)| *key == "item_type");

        match column_key {
            "item_type" => {
                let item_id = item.id.clone();
                let checked = self
                    .library
                    .read(cx)
                    .checked_item_ids
                    .iter()
                    .any(|id| id == &item_id);
                let label = item_type_label(&item.item_type);
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(render_row_checkbox(
                        row_ix,
                        item_id,
                        checked,
                        self.library.clone(),
                    ))
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(0x6b6b70))
                            .child(label),
                    )
                    .into_any_element()
            }
            "title" => {
                // 隐藏类型列时勾选框前移到标题列，保留多选能力
                let item_id = item.id.clone();
                let checked = self
                    .library
                    .read(cx)
                    .checked_item_ids
                    .iter()
                    .any(|id| id == &item_id);
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .overflow_hidden()
                    .when(!has_type_column, |row| {
                        row.child(render_row_checkbox(
                            row_ix,
                            item_id,
                            checked,
                            self.library.clone(),
                        ))
                    })
                    .child(
                        div()
                            .overflow_hidden()
                            .child(SharedString::from(item.title.clone())),
                    )
                    .into_any_element()
            }
            "first_author" => div()
                .overflow_hidden()
                .child(first_author(item))
                .into_any_element(),
            "year" => div()
                .child(
                    item.year
                        .map(|year| year.to_string())
                        .unwrap_or_default(),
                )
                .into_any_element(),
            "venue" => div()
                .overflow_hidden()
                .text_color(rgb(0x5b5b61))
                .child(SharedString::from(item.venue.clone()))
                .into_any_element(),
            "attachments" => div()
                .text_xs()
                .text_color(rgb(0x6b6b70))
                .child(if item.attachments.is_empty() {
                    String::new()
                } else {
                    item.attachments.len().to_string()
                })
                .into_any_element(),
            _ => {
                let status = &item.agent_metadata.read_status;
                let color = match status {
                    ReadStatus::Unread => rgb(0x8a8a90),
                    ReadStatus::Skimmed => rgb(0xb5812a),
                    ReadStatus::Analyzed => rgb(0x2f8a5b),
                };
                div()
                    .text_xs()
                    .text_color(color)
                    .child(read_status_label(status))
                    .into_any_element()
            }
        }
    }

    fn context_menu(
        &mut self,
        row_ix: usize,
        menu: PopupMenu,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> PopupMenu {
        let row_id = self.item_id_at(row_ix, cx).map(str::to_string);
        let default_format = self.library.read(cx).default_citation_style();
        build_item_action_menu(menu, &self.panel, row_id, default_format)
    }

    fn render_empty(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child("没有匹配的条目，试试清空搜索或切换左侧分组")
    }
}

/// 行内多选勾选框，供类型列或标题列复用
fn render_row_checkbox(
    row_ix: usize,
    item_id: String,
    checked: bool,
    library: Entity<LibraryState>,
) -> AnyElement {
    div()
        .id(("row-check", row_ix))
        .flex_none()
        .size(px(13.0))
        .rounded(px(3.0))
        .border_1()
        .border_color(if checked {
            rgb(0x2f6feb)
        } else {
            rgb(0xbfbfc6)
        })
        .bg(if checked { rgb(0x2f6feb) } else { rgb(0xffffff) })
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(10.0))
        .text_color(rgb(0xffffff))
        .when(checked, |this| this.child("✓"))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            library.update(cx, |state, cx| state.toggle_checked_item(&item_id, cx));
        })
        .into_any_element()
}

fn first_author(item: &Item) -> SharedString {
    item.authors
        .first()
        .map(|author| format!("{} {}", author.first, author.last))
        .unwrap_or_default()
        .into()
}

fn is_pdf_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
}

/// 拖拽时跟随鼠标的浮层
struct DragPreview {
    label: SharedString,
}

impl Render for DragPreview {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_3()
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(rgb(0xd4d4d8))
            .bg(rgb(0xffffff))
            .shadow_md()
            .text_sm()
            .child(self.label.clone())
    }
}
