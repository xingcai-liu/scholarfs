use gpui_kit::component::{
    Sizable as _,
    WindowExt as _,
    button::Button,
    input::{Input, InputEvent, InputState, Textarea, TextareaState},
    tab::{Tab, TabBar},
    text::TextView,
};
use gpui_kit::gpui::*;
use gpui_kit::prelude::FluentBuilder as _;
use ratex_gpui::render::{Rendered, render_latex};
use scholarfs_core::models::{Author, Item};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::Duration;

use super::open_path;
use crate::state::{
    LibraryEvent, LibraryState, item_external_url, item_type_label, read_status_label,
};

/// 输入停顿多久后自动落盘
const SAVE_DEBOUNCE: Duration = Duration::from_millis(500);
/// 按 DOI 刷新后字段高亮的持续时间
const HIGHLIGHT_DURATION: Duration = Duration::from_secs(6);
const FORMULA_FONT_SIZE: f32 = 16.0;

/// 右栏顶部的三个视图
#[derive(Clone, Copy, PartialEq, Eq)]
enum DetailTab {
    Metadata,
    Notes,
    Json,
}

/// 元数据表单：每个字段一个独立输入控件，仅在切换选中条目时重建
struct MetadataForm {
    item_id: String,
    title: Entity<InputState>,
    authors: Entity<InputState>,
    year: Entity<InputState>,
    venue: Entity<InputState>,
    volume: Entity<InputState>,
    issue: Entity<InputState>,
    pages: Entity<InputState>,
    publisher: Entity<InputState>,
    place: Entity<InputState>,
    edition: Entity<InputState>,
    language: Entity<InputState>,
    issn: Entity<InputState>,
    isbn: Entity<InputState>,
    journal_abbreviation: Entity<InputState>,
    short_title: Entity<InputState>,
    series: Entity<InputState>,
    series_number: Entity<InputState>,
    keywords: Entity<InputState>,
    /// 用户自定义标签（关键词会自动并入标签索引）
    tags: Entity<InputState>,
    doi: Entity<InputState>,
    abstract_text: Entity<TextareaState>,
    _subscriptions: Vec<Subscription>,
}

impl MetadataForm {
    /// 把输入控件的当前内容写回条目
    fn apply_to(&self, item: &mut Item, cx: &App) {
        item.title = self.title.read(cx).value().trim().to_string();
        item.authors = parse_authors(&self.authors.read(cx).value());
        item.year = self.year.read(cx).value().trim().parse::<i32>().ok();
        item.venue = self.venue.read(cx).value().trim().to_string();
        item.keywords = split_list(&self.keywords.read(cx).value());
        item.tags = split_list(&self.tags.read(cx).value());
        item.abstract_text = self.abstract_text.read(cx).value().to_string();

        let publication = &mut item.publication;
        publication.volume = self.volume.read(cx).value().trim().to_string();
        publication.issue = self.issue.read(cx).value().trim().to_string();
        publication.pages = self.pages.read(cx).value().trim().to_string();
        publication.publisher = self.publisher.read(cx).value().trim().to_string();
        publication.place = self.place.read(cx).value().trim().to_string();
        publication.edition = self.edition.read(cx).value().trim().to_string();
        publication.language = self.language.read(cx).value().trim().to_string();
        publication.issn = self.issn.read(cx).value().trim().to_string();
        publication.isbn = self.isbn.read(cx).value().trim().to_string();
        publication.journal_abbreviation = self
            .journal_abbreviation
            .read(cx)
            .value()
            .trim()
            .to_string();
        publication.short_title = self.short_title.read(cx).value().trim().to_string();
        publication.series = self.series.read(cx).value().trim().to_string();
        publication.series_number = self.series_number.read(cx).value().trim().to_string();

        let doi = self.doi.read(cx).value().trim().to_string();
        if doi.is_empty() {
            item.identifiers.remove("doi");
        } else {
            item.identifiers.insert("doi".to_string(), doi);
        }
    }

    /// JSON 源码保存后，用磁盘上的最新条目回填表单
    fn sync_from(&self, item: &Item, window: &mut Window, cx: &mut App) {
        self.title
            .update(cx, |state, cx| state.set_value(item.title.clone(), window, cx));
        self.authors.update(cx, |state, cx| {
            state.set_value(authors_to_string(&item.authors), window, cx)
        });
        self.year.update(cx, |state, cx| {
            state.set_value(item.year.map(|year| year.to_string()).unwrap_or_default(), window, cx)
        });
        self.venue
            .update(cx, |state, cx| state.set_value(item.venue.clone(), window, cx));
        let publication = &item.publication;
        let set = |input: &Entity<InputState>, value: &str, window: &mut Window, cx: &mut App| {
            let value = value.to_string();
            input.update(cx, |state, cx| state.set_value(value, window, cx));
        };
        set(&self.volume, &publication.volume, window, cx);
        set(&self.issue, &publication.issue, window, cx);
        set(&self.pages, &publication.pages, window, cx);
        set(&self.publisher, &publication.publisher, window, cx);
        set(&self.place, &publication.place, window, cx);
        set(&self.edition, &publication.edition, window, cx);
        set(&self.language, &publication.language, window, cx);
        set(&self.issn, &publication.issn, window, cx);
        set(&self.isbn, &publication.isbn, window, cx);
        set(
            &self.journal_abbreviation,
            &publication.journal_abbreviation,
            window,
            cx,
        );
        set(&self.short_title, &publication.short_title, window, cx);
        set(&self.series, &publication.series, window, cx);
        set(&self.series_number, &publication.series_number, window, cx);
        self.keywords
            .update(cx, |state, cx| state.set_value(item.keywords.join("、"), window, cx));
        self.tags
            .update(cx, |state, cx| state.set_value(item.tags.join("、"), window, cx));
        self.doi.update(cx, |state, cx| {
            state.set_value(item.identifiers.get("doi").cloned().unwrap_or_default(), window, cx)
        });
        self.abstract_text.update(cx, |state, cx| {
            state.set_value(item.abstract_text.clone(), window, cx)
        });
    }
}

/// 右栏：元数据表单 / AI 笔记与公式 / JSON 源码
pub struct DetailPanel {
    library: Entity<LibraryState>,
    tab: DetailTab,
    form: Option<MetadataForm>,
    json_editor: Option<Entity<TextareaState>>,
    _json_sub: Option<Subscription>,
    json_error: Option<SharedString>,
    json_dirty: bool,
    /// 条目被表单修改后，需要重新生成 JSON 源码（用户正在编辑 JSON 时不覆盖）
    json_sync_pending: bool,
    /// JSON 源码保存后，需要用新条目回填元数据表单
    form_sync_pending: bool,
    save_task: Option<Task<()>>,
    formula_cache: HashMap<String, Option<Rendered>>,
    formula_dpr: f32,
    /// 默认隐藏空字段；打开后显示全部元数据输入框
    show_all_fields: bool,
    /// 按 DOI 刷新后需要高亮的字段键
    highlighted_fields: HashSet<String>,
    highlight_task: Option<Task<()>>,
    /// 底栏提示（按 DOI 更新进度、附件删除结果等）
    status: Option<SharedString>,
    _library_sub: Subscription,
}

impl DetailPanel {
    pub fn new(
        library: Entity<LibraryState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let library_events = cx.subscribe_in(
            &library,
            window,
            |this, _, event: &LibraryEvent, window, cx| {
                match event {
                    LibraryEvent::ItemsChanged | LibraryEvent::SelectionChanged => {
                        this.ensure_form(window, cx);
                    }
                    LibraryEvent::ItemRefreshed { item_id, fields } => {
                        this.ensure_form(window, cx);
                        this.form_sync_pending = true;
                        this.json_sync_pending = true;
                        // 只有刷新的是当前展示的条目时才高亮，避免串到其他条目
                        if this.library.read(cx).selected_item_id.as_deref()
                            == Some(item_id.as_str())
                        {
                            this.highlight_fields(fields, cx);
                        }
                    }
                    LibraryEvent::PdfFetched { error, .. } => {
                        this.status = Some(match error {
                            Some(err) => format!("获取 PDF 失败：{err}").into(),
                            None => "PDF 已下载并归档为附件".into(),
                        });
                    }
                    _ => {}
                }
                cx.notify();
            },
        );

        Self {
            library,
            tab: DetailTab::Metadata,
            form: None,
            json_editor: None,
            _json_sub: None,
            json_error: None,
            json_dirty: false,
            json_sync_pending: false,
            form_sync_pending: false,
            save_task: None,
            formula_cache: HashMap::new(),
            formula_dpr: 1.0,
            show_all_fields: false,
            highlighted_fields: HashSet::new(),
            highlight_task: None,
            status: None,
            _library_sub: library_events,
        }
    }

    /// 选中条目变化时重建表单控件
    fn ensure_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selected = self.library.read(cx).selected_item().cloned();
        let Some(item) = selected else {
            self.form = None;
            self.json_editor = None;
            self._json_sub = None;
            self.save_task = None;
            self.json_error = None;
            self.json_dirty = false;
            self.highlighted_fields.clear();
            self.highlight_task = None;
            return;
        };

        if self.form.as_ref().is_some_and(|form| form.item_id == item.id) {
            return;
        }
        // 切换条目时先把上一条未到防抖时间的修改落盘，避免丢失
        if self.save_task.is_some() {
            self.flush_save(cx);
        }
        self.build_form(item, window, cx);
    }

    fn build_form(&mut self, item: Item, window: &mut Window, cx: &mut Context<Self>) {
        let item_id = item.id.clone();

        let title = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(item.title.clone())
                .placeholder("标题")
        });
        let authors = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(authors_to_string(&item.authors))
                .placeholder("作者，用逗号分隔")
        });
        let year = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(item.year.map(|year| year.to_string()).unwrap_or_default())
                .placeholder("年份")
        });
        let venue = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(item.venue.clone())
                .placeholder("期刊 / 会议 / 来源")
        });
        let publication = item.publication.clone();
        let volume = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(publication.volume.clone())
                .placeholder("卷")
        });
        let issue = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(publication.issue.clone())
                .placeholder("期")
        });
        let pages = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(publication.pages.clone())
                .placeholder("页码，如 45-67")
        });
        let publisher = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(publication.publisher.clone())
                .placeholder("出版社")
        });
        let place = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(publication.place.clone())
                .placeholder("出版地")
        });
        let edition = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(publication.edition.clone())
                .placeholder("版次")
        });
        let language = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(publication.language.clone())
                .placeholder("语言")
        });
        let issn = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(publication.issn.clone())
                .placeholder("ISSN")
        });
        let isbn = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(publication.isbn.clone())
                .placeholder("ISBN")
        });
        let journal_abbreviation = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(publication.journal_abbreviation.clone())
                .placeholder("期刊缩写")
        });
        let short_title = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(publication.short_title.clone())
                .placeholder("短标题")
        });
        let series = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(publication.series.clone())
                .placeholder("丛书")
        });
        let series_number = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(publication.series_number.clone())
                .placeholder("丛书编号")
        });
        let keywords = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(item.keywords.join("、"))
                .placeholder("关键词，用逗号分隔")
        });
        let tags = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(item.tags.join("、"))
                .placeholder("自定义标签，用逗号分隔；关键词会自动作为标签")
        });
        let doi = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(item.identifiers.get("doi").cloned().unwrap_or_default())
                .placeholder("DOI")
        });
        let abstract_text = cx.new(|cx| {
            TextareaState::new(window, cx)
                .default_value(item.abstract_text.clone())
                .placeholder("摘要")
        });

        let mut subscriptions = Vec::new();
        for input in [
            &title,
            &authors,
            &year,
            &venue,
            &volume,
            &issue,
            &pages,
            &publisher,
            &place,
            &edition,
            &language,
            &issn,
            &isbn,
            &journal_abbreviation,
            &short_title,
            &series,
            &series_number,
            &keywords,
            &tags,
            &doi,
        ] {
            subscriptions.push(cx.subscribe(input, |this, _, event: &InputEvent, cx| {
                this.on_field_event(event, cx);
            }));
        }
        subscriptions.push(cx.subscribe(
            &abstract_text,
            |this, _, event: &InputEvent, cx| this.on_field_event(event, cx),
        ));

        let json = serde_json::to_string_pretty(&item).unwrap_or_default();
        let json_editor = cx.new(|cx| TextareaState::new(window, cx).default_value(json));
        let json_sub = cx.subscribe(
            &json_editor,
            |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.json_dirty = true;
                    this.json_error = None;
                    cx.notify();
                }
            },
        );

        self.save_task = None;
        self.json_editor = Some(json_editor);
        self._json_sub = Some(json_sub);
        self.json_error = None;
        self.json_dirty = false;
        self.json_sync_pending = false;
        self.form_sync_pending = false;
        self.highlighted_fields.clear();
        self.highlight_task = None;
        self.form = Some(MetadataForm {
            item_id,
            title,
            authors,
            year,
            venue,
            volume,
            issue,
            pages,
            publisher,
            place,
            edition,
            language,
            issn,
            isbn,
            journal_abbreviation,
            short_title,
            series,
            series_number,
            keywords,
            tags,
            doi,
            abstract_text,
            _subscriptions: subscriptions,
        });
    }

    fn on_field_event(&mut self, event: &InputEvent, cx: &mut Context<Self>) {
        match event {
            InputEvent::Change => self.schedule_save(cx),
            InputEvent::Blur => self.flush_save(cx),
            _ => {}
        }
    }

    /// 每次输入都重置 500ms 计时器，只有停顿后才真正写盘
    fn schedule_save(&mut self, cx: &mut Context<Self>) {
        self.save_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_DEBOUNCE).await;
            let _ = this.update(cx, |this, cx| this.flush_save(cx));
        }));
    }

    fn flush_save(&mut self, cx: &mut Context<Self>) {
        self.save_task = None;
        let Some(form) = self.form.as_ref() else {
            return;
        };
        let Some(current) = self.library.read(cx).store.items.get(&form.item_id).cloned() else {
            return;
        };
        let mut item = current;
        form.apply_to(&mut item, cx);
        self.library
            .update(cx, |state, cx| state.update_item(item, cx));
        self.json_sync_pending = true;
        cx.notify();
    }

    /// 高亮按 DOI 刷新后变化的字段，几秒后自动恢复
    fn highlight_fields(&mut self, fields: &[String], cx: &mut Context<Self>) {
        self.highlighted_fields = fields.iter().cloned().collect();
        self.highlight_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(HIGHLIGHT_DURATION).await;
            let _ = this.update(cx, |this, cx| {
                this.highlighted_fields.clear();
                this.highlight_task = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// 渲染前应用延迟同步：JSON 保存后回填表单，表单保存后刷新 JSON
    fn apply_pending_syncs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.library.read(cx).selected_item().cloned() else {
            return;
        };

        let sync_form = self.form_sync_pending;
        let sync_json = self.json_sync_pending;
        if sync_form {
            self.form_sync_pending = false;
            self.json_sync_pending = false;
            if let Some(form) = self.form.as_ref() {
                form.sync_from(&item, window, cx);
            }
        }

        if sync_json {
            self.json_sync_pending = false;
            if !self.json_dirty
                && let Some(editor) = self.json_editor.as_ref()
            {
                let json = serde_json::to_string_pretty(&item).unwrap_or_default();
                editor.update(cx, |state, cx| state.set_value(json, window, cx));
            }
        }
    }

    fn set_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        let tab = match index {
            1 => DetailTab::Notes,
            2 => DetailTab::Json,
            _ => DetailTab::Metadata,
        };
        if self.tab == tab {
            return;
        }
        self.tab = tab;
        // 切到 JSON 时把磁盘上的最新内容同步进编辑器
        if tab == DetailTab::Json && !self.json_dirty {
            self.json_sync_pending = true;
        }
        cx.notify();
    }

    fn render_tabs(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let selected = match self.tab {
            DetailTab::Metadata => 0,
            DetailTab::Notes => 1,
            DetailTab::Json => 2,
        };
        let panel = cx.entity().downgrade();

        TabBar::new("detail-tabs")
            .underline()
            .selected_index(selected)
            .on_click(move |index: &usize, _window, cx| {
                let _ = panel.update(cx, |this, cx| this.set_tab(*index, cx));
            })
            .child(Tab::new().label("元数据"))
            .child(Tab::new().label("AI 笔记"))
            .child(Tab::new().label("JSON 源码"))
            .into_any_element()
    }

    fn render_metadata(&mut self, item: &Item, cx: &mut Context<Self>) -> AnyElement {
        let show_all = self.show_all_fields;
        let highlighted = self.highlighted_fields.clone();
        let Some(form) = self.form.as_ref() else {
            return div().into_any_element();
        };
        let input_field = |label: &'static str, input: &Entity<InputState>, key: &str| {
            field(label, input, highlighted.contains(key))
        };
        let publication = &item.publication;
        let volume_row = show_all
            || !publication.volume.trim().is_empty()
            || !publication.issue.trim().is_empty()
            || !publication.pages.trim().is_empty();
        let publisher_row = show_all
            || !publication.publisher.trim().is_empty()
            || !publication.place.trim().is_empty();
        let edition_row = show_all
            || !publication.edition.trim().is_empty()
            || !publication.language.trim().is_empty();
        let serial_row = show_all
            || !publication.issn.trim().is_empty()
            || !publication.isbn.trim().is_empty();
        let abbreviation_row = show_all
            || !publication.journal_abbreviation.trim().is_empty()
            || !publication.short_title.trim().is_empty();
        let series_row = show_all
            || !publication.series.trim().is_empty()
            || !publication.series_number.trim().is_empty();

        let meta = div()
            .flex()
            .flex_col()
            .gap_1()
            .text_sm()
            .child(meta_row("类型", item_type_label(&item.item_type)))
            .child(meta_row(
                "AI 状态",
                read_status_label(&item.agent_metadata.read_status),
            ))
            .child(meta_row(
                "更新时间",
                &item.updated_at.format("%Y-%m-%d %H:%M").to_string(),
            ));

        let toggle = Button::new("toggle-empty-fields")
            .small()
            .label(if show_all {
                "隐藏空字段"
            } else {
                "显示全部字段"
            })
            .on_click(cx.listener(|this, _, _, cx| {
                this.show_all_fields = !this.show_all_fields;
                cx.notify();
            }));

        let fields = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().flex().justify_end().child(toggle))
            .child(input_field("标题", &form.title, "title"))
            .child(input_field("作者", &form.authors, "authors"))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(div().flex_1().child(input_field("年份", &form.year, "year")))
                    .child(div().flex_1().child(input_field("DOI", &form.doi, "doi"))),
            )
            .child(input_field("期刊 / 会议", &form.venue, "venue"))
            .when(volume_row, |this| {
                this.child(
                    div()
                        .flex()
                        .gap_2()
                        .when(show_all || !publication.volume.trim().is_empty(), |row| {
                            row.child(div().flex_1().child(input_field("卷", &form.volume, "volume")))
                        })
                        .when(show_all || !publication.issue.trim().is_empty(), |row| {
                            row.child(div().flex_1().child(input_field("期", &form.issue, "issue")))
                        })
                        .when(show_all || !publication.pages.trim().is_empty(), |row| {
                            row.child(div().flex_1().child(input_field("页码", &form.pages, "pages")))
                        }),
                )
            })
            .when(publisher_row, |this| {
                this.child(
                    div()
                        .flex()
                        .gap_2()
                        .when(
                            show_all || !publication.publisher.trim().is_empty(),
                            |row| {
                                row.child(div().flex_1().child(input_field(
                                    "出版社",
                                    &form.publisher,
                                    "publisher",
                                )))
                            },
                        )
                        .when(show_all || !publication.place.trim().is_empty(), |row| {
                            row.child(div().flex_1().child(input_field("出版地", &form.place, "place")))
                        }),
                )
            })
            .when(edition_row, |this| {
                this.child(
                    div()
                        .flex()
                        .gap_2()
                        .when(show_all || !publication.edition.trim().is_empty(), |row| {
                            row.child(div().flex_1().child(input_field("版次", &form.edition, "edition")))
                        })
                        .when(show_all || !publication.language.trim().is_empty(), |row| {
                            row.child(div().flex_1().child(input_field(
                                "语言",
                                &form.language,
                                "language",
                            )))
                        }),
                )
            })
            .when(serial_row, |this| {
                this.child(
                    div()
                        .flex()
                        .gap_2()
                        .when(show_all || !publication.issn.trim().is_empty(), |row| {
                            row.child(div().flex_1().child(input_field("ISSN", &form.issn, "issn")))
                        })
                        .when(show_all || !publication.isbn.trim().is_empty(), |row| {
                            row.child(div().flex_1().child(input_field("ISBN", &form.isbn, "isbn")))
                        }),
                )
            })
            .when(abbreviation_row, |this| {
                this.child(
                    div()
                        .flex()
                        .gap_2()
                        .when(
                            show_all || !publication.journal_abbreviation.trim().is_empty(),
                            |row| {
                                row.child(div().flex_1().child(input_field(
                                    "期刊缩写",
                                    &form.journal_abbreviation,
                                    "journal_abbreviation",
                                )))
                            },
                        )
                        .when(
                            show_all || !publication.short_title.trim().is_empty(),
                            |row| {
                                row.child(div().flex_1().child(input_field(
                                    "短标题",
                                    &form.short_title,
                                    "short_title",
                                )))
                            },
                        ),
                )
            })
            .when(series_row, |this| {
                this.child(
                    div()
                        .flex()
                        .gap_2()
                        .when(show_all || !publication.series.trim().is_empty(), |row| {
                            row.child(div().flex_1().child(input_field("丛书", &form.series, "series")))
                        })
                        .when(show_all || !publication.series_number.trim().is_empty(), |row| {
                            row.child(div().flex_1().child(input_field(
                                "丛书编号",
                                &form.series_number,
                                "series_number",
                            )))
                        }),
                )
            })
            .when(show_all || !item.keywords.is_empty(), |this| {
                this.child(input_field("关键词", &form.keywords, "keywords"))
            })
            .when(
                show_all || !item.tags.is_empty() || !item.keywords.is_empty(),
                |this| this.child(input_field("标签", &form.tags, "tags")),
            )
            .when(show_all || !item.abstract_text.trim().is_empty(), |this| {
                this.child(textarea_field(
                    "摘要",
                    &form.abstract_text,
                    highlighted.contains("abstract"),
                ))
            });

        // 附件拖入区：文件复制到 storage/<item_id>/ 后绑定到条目
        let library = self.library.clone();
        let item_id = form.item_id.clone();
        let drop_zone = div()
            .id("detail-drop-zone")
            .flex()
            .items_center()
            .justify_center()
            .h(px(56.0))
            .rounded_md()
            .border_1()
            .border_dashed()
            .border_color(rgb(0xd4d4d8))
            .text_xs()
            .text_color(rgb(0x8a8a90))
            .child("拖入 PDF 或其他附件，复制到当前附件存储目录")
            .drag_over::<ExternalPaths>(|style, _, _, _| style.bg(rgb(0xeef4ff)))
            .on_drop::<ExternalPaths>(move |paths, _, cx| {
                for path in paths.paths() {
                    if path.is_file() {
                        library.update(cx, |state, cx| state.attach_file(&item_id, path, cx));
                    }
                }
            });

        div()
            .id("detail-metadata-scroll")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_3()
            .overflow_y_scroll()
            .child(meta)
            .child(fields)
            .child(self.render_attachments(item, cx))
            .child(drop_zone)
            .into_any_element()
    }

    fn render_notes(&mut self, item: &Item, window: &mut Window) -> AnyElement {
        let dpr = window.scale_factor();
        if (self.formula_dpr - dpr).abs() > f32::EPSILON {
            self.formula_cache.clear();
            self.formula_dpr = dpr;
        }

        let mut blocks: Vec<AnyElement> = Vec::new();

        if !item.agent_metadata.summary.is_empty() {
            blocks.push(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_2()
                    .rounded_md()
                    .bg(rgb(0xf1f6ff))
                    .child(div().text_xs().text_color(rgb(0x3a5c8a)).child("AI 摘要"))
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(0x2a2a2e))
                            .child(SharedString::from(item.agent_metadata.summary.clone())),
                    )
                    .into_any_element(),
            );
        }

        if item.notes.trim().is_empty() {
            blocks.push(
                div()
                    .text_sm()
                    .text_color(rgb(0x8a8a90))
                    .child("暂无笔记：在 JSON 源码 Tab 中填写 notes 字段，支持 Markdown 与 $$...$$ 公式块")
                    .into_any_element(),
            );
        } else {
            // 按 $$ 切分：奇数段是块级公式，偶数段交给 Markdown 渲染
            for (index, segment) in item.notes.split("$$").enumerate() {
                if index % 2 == 1 {
                    blocks.push(self.render_formula(segment.trim(), window));
                } else if !segment.trim().is_empty() {
                    // 每段使用独立 ID，避免同屏多个 Markdown 视图共享同一份元素状态
                    blocks.push(
                        TextView::markdown(
                            ("note-segment", index),
                            SharedString::from(segment.to_string()),
                        )
                        .selectable(true)
                        .into_any_element(),
                    );
                }
            }
        }

        div()
            .id("detail-notes-scroll")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_3()
            .overflow_y_scroll()
            .children(blocks)
            .into_any_element()
    }

    fn render_formula(&mut self, latex: &str, window: &Window) -> AnyElement {
        if latex.is_empty() {
            return div().into_any_element();
        }
        let dpr = window.scale_factor();
        let rendered = self
            .formula_cache
            .entry(latex.to_string())
            .or_insert_with(|| render_latex(latex, FORMULA_FONT_SIZE, dpr, rgb(0x1e1e20).into()));

        match rendered {
            Some(rendered) => div()
                .flex()
                .justify_center()
                .w_full()
                .child(
                    img(rendered.image.clone())
                        .w(px(rendered.width))
                        .h(px(rendered.height)),
                )
                .into_any_element(),
            None => div()
                .px_2()
                .py_1()
                .rounded_md()
                .bg(rgb(0xfbeceb))
                .text_xs()
                .text_color(rgb(0xb42318))
                .child(SharedString::from(format!("公式解析失败：{latex}")))
                .into_any_element(),
        }
    }

    fn render_json(&mut self, item: &Item, cx: &mut Context<Self>) -> AnyElement {
        let Some(editor) = self.json_editor.as_ref() else {
            return div().into_any_element();
        };

        let panel = cx.entity().downgrade();

        let save_editor = editor.clone();
        let save_library = self.library.clone();
        let save_panel = panel.clone();
        let save = Button::new("json-save")
            .small()
            .label("校验并保存")
            .on_click(move |_, _, cx| {
                let raw = save_editor.read(cx).value().to_string();
                match serde_json::from_str::<Item>(&raw) {
                    Ok(item) => {
                        save_library.update(cx, |state, cx| state.update_item(item, cx));
                        let _ = save_panel.update(cx, |this, cx| {
                            this.form_sync_pending = true;
                            this.json_dirty = false;
                            this.json_error = None;
                            cx.notify();
                        });
                    }
                    Err(err) => {
                        let _ = save_panel.update(cx, |this, cx| {
                            this.json_error = Some(format!("JSON 校验失败：{err}").into());
                            cx.notify();
                        });
                    }
                }
            });

        let reset_item = item.clone();
        let reset_editor = editor.clone();
        let reset_panel = panel;
        let reset = Button::new("json-reset")
            .small()
            .label("重置")
            .on_click(move |_, window, cx| {
                let json = serde_json::to_string_pretty(&reset_item).unwrap_or_default();
                reset_editor.update(cx, |state, cx| state.set_value(json, window, cx));
                let _ = reset_panel.update(cx, |this, cx| {
                    this.json_dirty = false;
                    this.json_error = None;
                    cx.notify();
                });
            });

        div()
            .flex()
            .flex_col()
            .gap_2()
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(save)
                    .child(reset)
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(0x8a8a90))
                            .child("保存前按 Item 结构强校验"),
                    ),
            )
            .when_some(self.json_error.clone(), |this, error| {
                this.child(div().text_xs().text_color(rgb(0xb42318)).child(error))
            })
            .child(
                div().flex_1().min_h_0().child(
                    Textarea::new(editor)
                        .h(relative(1.0))
                        .font_family("Consolas"),
                ),
            )
            .into_any_element()
    }

    /// 按当前条目的 DOI / arXiv 编号抓取元数据并补齐空字段
    fn refresh_doi(&mut self, item_id: String, cx: &mut Context<Self>) {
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
                .spawn(async move {
                    scholarfs_core::importer::remote::fetch_identifier(&fetch_input)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(candidate) => {
                        let changed = this.library.update(cx, |state, cx| {
                            state.apply_refreshed_candidate(&item_id, &candidate, cx)
                        });
                        this.status = Some(
                            if changed {
                                format!("已根据 {identifier} 更新缺失字段（变化项已高亮）")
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

    /// 按 DOI / arXiv 获取 PDF，下载完成后自动归档为附件
    fn fetch_pdf(&mut self, item_id: String, cx: &mut Context<Self>) {
        let result = self
            .library
            .update(cx, |state, cx| state.fetch_pdf(&item_id, cx));
        self.status = Some(match result {
            Ok(()) => "正在获取 PDF…".into(),
            Err(message) => message.into(),
        });
        cx.notify();
    }

    /// 删除附件前确认：托管附件会连同 storage 中的文件一起删除
    fn confirm_delete_attachment(
        &mut self,
        item_id: String,
        attachment_id: String,
        filename: String,
        managed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let panel = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let item_id = item_id.clone();
            let attachment_id = attachment_id.clone();
            let filename = filename.clone();
            let panel = panel.clone();
            alert
                .title("删除附件")
                .description(SharedString::from(if managed {
                    format!("将删除附件「{filename}」及当前存储目录中的文件，此操作不可撤销。")
                } else {
                    format!("将从条目中移除附件「{filename}」，原文件不会被删除。")
                }))
                .show_cancel(true)
                .on_ok(move |_, _, cx| {
                    let item_id = item_id.clone();
                    let attachment_id = attachment_id.clone();
                    let filename = filename.clone();
                    let _ = panel.update(cx, |this, cx| {
                        let removed = this.library.update(cx, |state, cx| {
                            state.delete_attachment(&item_id, &attachment_id, cx)
                        });
                        this.status = Some(if removed {
                            format!("已删除附件：{filename}")
                        } else {
                            "删除附件失败".to_string()
                        }
                        .into());
                        cx.notify();
                    });
                    true
                })
        });
    }

    fn render_footer(&mut self, selected: Option<&Item>, cx: &mut Context<Self>) -> AnyElement {
        let Some(item) = selected else {
            return div()
                .text_xs()
                .text_color(rgb(0xa0a0a6))
                .child("AI 笔记、公式与 JSON 源码都保存在条目自身的 JSON 中")
                .into_any_element();
        };

        let pdf_library = self.library.clone();
        let storage_library = self.library.clone();
        let pdf_item = item.id.clone();
        let storage_item = item.id.clone();
        let refresh_item = item.id.clone();
        let fetch_item = item.id.clone();
        let open_link_url = item_external_url(item);

        div()
            .flex()
            .flex_col()
            .gap_2()
            .pt_3()
            .border_t_1()
            .border_color(rgb(0xe2e2e5))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        Button::new("open-link")
                            .small()
                            .label("打开链接")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                match open_link_url.clone() {
                                    Some(url) => {
                                        cx.open_url(&url);
                                        this.status =
                                            Some(format!("已在默认浏览器打开：{url}").into());
                                    }
                                    None => {
                                        this.status =
                                            Some("该条目没有可打开的 URL 或 DOI".into());
                                    }
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("open-pdf")
                            .small()
                            .label("打开 PDF")
                            .on_click(move |_, _, cx| {
                                if let Some(path) = primary_pdf_path(&pdf_library, &pdf_item, cx) {
                                    open_path(&path);
                                }
                            }),
                    )
                    .child(
                        Button::new("open-storage")
                            .small()
                            .label("打开当前附件目录")
                            .on_click(move |_, _, cx| {
                                let dir = storage_library
                                    .read(cx)
                                    .store
                                    .paths
                                    .storage
                                    .join(&storage_item);
                                let _ = std::fs::create_dir_all(&dir);
                                open_path(&dir);
                            }),
                    )
                    .child(
                        Button::new("fetch-pdf")
                            .small()
                            .label("获取 PDF")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.fetch_pdf(fetch_item.clone(), cx);
                            })),
                    )
                    .child(
                        Button::new("refresh-doi")
                            .small()
                            .label("按 DOI 更新")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.refresh_doi(refresh_item.clone(), cx);
                            })),
                    ),
            )
            .when_some(self.status.clone(), |this, status| {
                this.child(
                    div()
                        .text_xs()
                        .text_color(rgb(0x3a5c8a))
                        .child(status),
                )
            })
            .into_any_element()
    }
}

impl Render for DetailPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.apply_pending_syncs(window, cx);

        let selected = self.library.read(cx).selected_item().cloned();

        div()
            .w_full()
            .h_full()
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .border_l_1()
            .border_color(rgb(0xe2e2e5))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(0x8a8a90))
                            .child("条目详情"),
                    )
                    .when_some(selected.as_ref(), |this, item| {
                        this.child(
                            div()
                                .text_xs()
                                .text_color(rgb(0xa0a0a6))
                                .child(format!(
                                    "{} · {}",
                                    item_type_label(&item.item_type),
                                    item.id
                                )),
                        )
                    }),
            )
            .child(self.render_tabs(cx))
            .child(match selected.clone() {
                Some(item) => match self.tab {
                    DetailTab::Metadata => self.render_metadata(&item, cx),
                    DetailTab::Notes => self.render_notes(&item, window),
                    DetailTab::Json => self.render_json(&item, cx),
                },
                None => div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_sm()
                    .text_color(rgb(0x8a8a90))
                    .child("在中间列表选择一条文献，或点击「新建」创建条目")
                    .into_any_element(),
            })
            .child(self.render_footer(selected.as_ref(), cx))
    }
}

fn field(label: &'static str, input: &Entity<InputState>, highlighted: bool) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .text_xs()
                .text_color(if highlighted {
                    rgb(0x9a6b00)
                } else {
                    rgb(0x8a8a90)
                })
                .when(highlighted, |this| {
                    this.px_1().rounded_sm().bg(rgb(0xfff1b8))
                })
                .child(label),
        )
        .child(Input::new(input).small().w_full())
        .into_any_element()
}

fn textarea_field(
    label: &'static str,
    input: &Entity<TextareaState>,
    highlighted: bool,
) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .text_xs()
                .text_color(if highlighted {
                    rgb(0x9a6b00)
                } else {
                    rgb(0x8a8a90)
                })
                .when(highlighted, |this| {
                    this.px_1().rounded_sm().bg(rgb(0xfff1b8))
                })
                .child(label),
        )
        .child(Textarea::new(input).h(px(120.0)).w_full())
        .into_any_element()
}

fn meta_row(label: &'static str, value: &str) -> AnyElement {
    div()
        .flex()
        .gap_2()
        .child(
            div()
                .w(px(56.0))
                .flex_shrink_0()
                .text_color(rgb(0x8a8a90))
                .child(label),
        )
        .child(
            div()
                .flex_1()
                .text_color(rgb(0x2a2a2e))
                .child(SharedString::from(value.to_string())),
        )
        .into_any_element()
}

impl DetailPanel {
    /// 附件列表：每行带删除按钮，托管附件删除时同步清理 storage 中的文件
    fn render_attachments(&mut self, item: &Item, cx: &mut Context<Self>) -> AnyElement {
        let panel = cx.entity().downgrade();
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(0x8a8a90))
                    .child(format!("附件（{}）", item.attachments.len())),
            )
            .when(item.attachments.is_empty(), |this| {
                this.child(
                    div()
                        .text_xs()
                        .text_color(rgb(0xa0a0a6))
                        .child("暂无附件"),
                )
            })
            .children(item.attachments.iter().map(|attachment| {
                let item_id = item.id.clone();
                let attachment_id = attachment.id.clone();
                let filename = attachment.filename.clone();
                let managed = self
                    .library
                    .read(cx)
                    .store
                    .managed_file_in_storage(&item_id, attachment)
                    .is_some();
                let panel = panel.clone();
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_sm()
                            .text_color(rgb(0x2a2a2e))
                            .child(SharedString::from(attachment.filename.clone())),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(0x8a8a90))
                            .child(attachment_role_label(&attachment.role)),
                    )
                    .child(
                        div()
                            .id(ElementId::Name(SharedString::from(format!(
                                "delete-attachment-{attachment_id}"
                            ))))
                            .px_1()
                            .rounded_sm()
                            .text_xs()
                            .text_color(rgb(0xb04a4a))
                            .cursor_pointer()
                            .hover(|this| this.bg(rgb(0xfdecec)))
                            .on_click(move |_, window, cx| {
                                let panel = panel.clone();
                                let item_id = item_id.clone();
                                let attachment_id = attachment_id.clone();
                                let filename = filename.clone();
                                let _ = panel.update(cx, |this, cx| {
                                    this.confirm_delete_attachment(
                                        item_id,
                                        attachment_id,
                                        filename,
                                        managed,
                                        window,
                                        cx,
                                    )
                                });
                            })
                            .child("删除"),
                    )
            }))
            .into_any_element()
    }
}

fn attachment_role_label(role: &str) -> &'static str {
    match role {
        "primary_pdf" => "主 PDF",
        "dataset" => "数据集",
        "code" => "代码",
        "supplement" => "补充材料",
        _ => "附件",
    }
}

fn primary_pdf_path(library: &Entity<LibraryState>, item_id: &str, cx: &App) -> Option<PathBuf> {
    let state = library.read(cx);
    let item = state.store.items.get(item_id)?;
    let attachment = item
        .attachments
        .iter()
        .find(|att| att.role == "primary_pdf" || att.mime_type == "application/pdf")?;
    Some(state.store.resolve_attachment_path(attachment))
}

fn authors_to_string(authors: &[Author]) -> String {
    authors
        .iter()
        .map(|author| {
            if author.first.is_empty() {
                author.last.clone()
            } else {
                format!("{} {}", author.first, author.last)
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// 「姓 名」格式按最后一个空格拆分为 first / last，中文姓名整体作为 last
fn parse_authors(raw: &str) -> Vec<Author> {
    raw.split([',', ';', '，', '；'])
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(|name| {
            let mut parts: Vec<&str> = name.split_whitespace().collect();
            if parts.len() > 1 {
                let last = parts.pop().unwrap_or_default().to_string();
                Author {
                    first: parts.join(" "),
                    last,
                    orcid: None,
                }
            } else {
                Author {
                    first: String::new(),
                    last: name.to_string(),
                    orcid: None,
                }
            }
        })
        .collect()
}

fn split_list(raw: &str) -> Vec<String> {
    raw.split([',', ';', '，', '；', '、'])
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .collect()
}
