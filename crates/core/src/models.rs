use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

pub const CURRENT_SCHEMA_VERSION: &str = "1.0";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ItemType {
    JournalArticle,
    ConferencePaper,
    Preprint,
    Book,
    Dataset,
    Software,
    Report,
    Other,
}

impl Default for ItemType {
    fn default() -> Self {
        Self::JournalArticle
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Author {
    pub first: String,
    pub last: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orcid: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum StorageMode {
    Managed, // 默认集中保存在 storage/<item_id>/ 下（相对路径）
    Linked,  // 保存在用户自定义的外部路径（绝对路径）
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Attachment {
    pub id: String,
    pub role: String, // "primary_pdf" | "dataset" | "code" | "supplement"
    pub filename: String,
    pub storage_mode: StorageMode,
    pub path: String,
    pub mime_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extracted_text_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ReadStatus {
    Unread,
    Skimmed,
    Analyzed,
}

impl Default for ReadStatus {
    fn default() -> Self {
        Self::Unread
    }
}

/// 出版信息：与 Zotero / BibTeX / RIS 的常用字段一一对应。
/// 未单独建模的字段（如 runningTime、medium 等）保存在 `extra` 中，避免导入时丢信息。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Publication {
    #[serde(default)]
    pub volume: String,
    #[serde(default)]
    pub issue: String,
    #[serde(default)]
    pub pages: String,
    #[serde(default)]
    pub num_pages: String,
    #[serde(default)]
    pub publisher: String,
    #[serde(default)]
    pub place: String,
    #[serde(default)]
    pub edition: String,
    #[serde(default)]
    pub series: String,
    #[serde(default)]
    pub series_number: String,
    #[serde(default)]
    pub journal_abbreviation: String,
    #[serde(default)]
    pub issn: String,
    #[serde(default)]
    pub isbn: String,
    #[serde(default)]
    pub language: String,
    #[serde(default)]
    pub short_title: String,
    #[serde(default)]
    pub section: String,
    #[serde(default)]
    pub conference_name: String,
    #[serde(default)]
    pub meeting_name: String,
    #[serde(default)]
    pub archive: String,
    #[serde(default)]
    pub archive_location: String,
    #[serde(default)]
    pub library_catalog: String,
    #[serde(default)]
    pub call_number: String,
    #[serde(default)]
    pub rights: String,
    /// 保留未建模的原始字段名与值（Zotero 字段名或 RIS/BibTeX 标签）
    #[serde(flatten, default)]
    pub extra: HashMap<String, String>,
}

impl Publication {
    pub fn is_empty(&self) -> bool {
        self.volume.is_empty()
            && self.issue.is_empty()
            && self.pages.is_empty()
            && self.num_pages.is_empty()
            && self.publisher.is_empty()
            && self.place.is_empty()
            && self.edition.is_empty()
            && self.series.is_empty()
            && self.series_number.is_empty()
            && self.journal_abbreviation.is_empty()
            && self.issn.is_empty()
            && self.isbn.is_empty()
            && self.language.is_empty()
            && self.short_title.is_empty()
            && self.section.is_empty()
            && self.conference_name.is_empty()
            && self.meeting_name.is_empty()
            && self.archive.is_empty()
            && self.archive_location.is_empty()
            && self.library_catalog.is_empty()
            && self.call_number.is_empty()
            && self.rights.is_empty()
            && self.extra.is_empty()
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentMetadata {
    #[serde(default)]
    pub read_status: ReadStatus,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub key_claims: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_analyzed_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Item {
    pub schema_version: String,
    pub id: String,
    #[serde(default)]
    pub citekey: String,
    pub item_type: ItemType,
    pub title: String,
    #[serde(default)]
    pub authors: Vec<Author>,
    #[serde(default)]
    pub year: Option<i32>,
    #[serde(default)]
    pub venue: String,
    /// 卷、期、页码、出版社等出版信息；旧版 JSON 缺失时自动为空
    #[serde(default, skip_serializing_if = "Publication::is_empty")]
    pub publication: Publication,
    #[serde(default)]
    pub identifiers: HashMap<String, String>,
    #[serde(default)]
    pub abstract_text: String,
    /// 用户自定义标签；keywords 在建立标签索引时自动视为默认标签
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub keywords: Vec<String>,
    #[serde(default)]
    pub attachments: Vec<Attachment>,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub agent_metadata: AgentMetadata,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl Item {
    pub fn new(title: impl Into<String>, item_type: ItemType) -> Self {
        let now = Utc::now();
        Self {
            schema_version: CURRENT_SCHEMA_VERSION.to_string(),
            id: format!("itm_{}", ulid::Ulid::new()),
            citekey: String::new(),
            item_type,
            title: title.into(),
            authors: Vec::new(),
            year: None,
            venue: String::new(),
            publication: Publication::default(),
            identifiers: HashMap::new(),
            abstract_text: String::new(),
            tags: Vec::new(),
            keywords: Vec::new(),
            attachments: Vec::new(),
            notes: String::new(),
            agent_metadata: AgentMetadata::default(),
            created_at: now,
            updated_at: now,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum GroupKind {
    Collection, // 保存在 groups/
    Subject,    // 保存在 subjects/
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Group {
    pub schema_version: String,
    pub id: String,
    pub kind: GroupKind,
    pub name: String,
    #[serde(default)]
    pub parent_id: Option<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub item_ids: Vec<String>,
    /// 外部来源标识（如 zotero:collectionKey），用于重复迁移时定位已有分组
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_id: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl Group {
    pub fn new(name: impl Into<String>, kind: GroupKind, parent_id: Option<String>) -> Self {
        let now = Utc::now();
        let prefix = match kind {
            GroupKind::Collection => "grp",
            GroupKind::Subject => "sub",
        };
        Self {
            schema_version: CURRENT_SCHEMA_VERSION.to_string(),
            id: format!("{prefix}_{}", ulid::Ulid::new()),
            kind,
            name: name.into(),
            parent_id,
            description: String::new(),
            item_ids: Vec::new(),
            external_id: None,
            created_at: now,
            updated_at: now,
        }
    }
}
