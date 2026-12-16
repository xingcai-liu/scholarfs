use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

/// 默认锁定目录名（不可更改）
pub const DIR_ITEMS: &str = "items";
pub const DIR_GROUPS: &str = "groups";
/// 学科分组与默认存储目录
pub const DIR_SUBJECTS: &str = "subjects";
pub const DIR_DEFAULT_STORAGE: &str = "storage";
pub const DIR_CACHE: &str = ".cache";
/// 库内索引目录（标签索引等），供外部工具读取
pub const DIR_INDEXES: &str = "indexes";
pub const CONFIG_FILENAME: &str = "config.json";
/// 用户自定义引文格式，放在库根目录
pub const CITATION_STYLES_FILENAME: &str = "citation_styles.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryConfig {
    pub library_name: String,
    /// 默认为 "storage"（相对库根目录）；也可设为外部绝对路径集中管理
    pub storage_root: PathBuf,
    pub auto_extract_pdf_text: bool,
    /// 复制引文时使用的默认格式键（内置或 citation_styles.json 中的自定义 key）
    #[serde(default = "default_citation_format")]
    pub default_citation_format: String,
    /// 中栏表格的列显示与排序偏好
    #[serde(default)]
    pub view: ViewConfig,
}

fn default_citation_format() -> String {
    "apa".to_string()
}

/// 中间条目表的视图偏好：显示哪些列、按哪一列排序以及排序方向
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewConfig {
    /// 需要显示的列键，保存时按默认列顺序排列
    #[serde(default = "default_visible_columns")]
    pub visible_columns: Vec<String>,
    /// 排序字段键，对应中间栏列键
    #[serde(default = "default_sort_column")]
    pub sort_column: String,
    /// 是否升序；默认按年份降序
    #[serde(default = "default_sort_ascending")]
    pub sort_ascending: bool,
}

pub fn default_visible_columns() -> Vec<String> {
    [
        "item_type",
        "title",
        "first_author",
        "year",
        "venue",
        "attachments",
        "read_status",
    ]
    .into_iter()
    .map(str::to_string)
    .collect()
}

pub fn default_sort_column() -> String {
    "year".to_string()
}

pub fn default_sort_ascending() -> bool {
    false
}

impl Default for ViewConfig {
    fn default() -> Self {
        Self {
            visible_columns: default_visible_columns(),
            sort_column: default_sort_column(),
            sort_ascending: default_sort_ascending(),
        }
    }
}

impl Default for LibraryConfig {
    fn default() -> Self {
        Self {
            library_name: "MyScholarLibrary".to_string(),
            storage_root: PathBuf::from(DIR_DEFAULT_STORAGE),
            auto_extract_pdf_text: true,
            default_citation_format: default_citation_format(),
            view: ViewConfig::default(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct LibraryPaths {
    pub root: PathBuf,
    pub items: PathBuf,
    pub groups: PathBuf,
    pub subjects: PathBuf,
    pub storage: PathBuf,
    /// 库内缓存目录（FTS 索引等），可随时删除重建
    pub cache: PathBuf,
    pub cache_extracted: PathBuf,
    /// 库内索引目录：标签反查表等，外部智能体可直接读取
    pub indexes: PathBuf,
    pub tags_db: PathBuf,
    /// 自定义引文格式文件
    pub citation_styles_file: PathBuf,
    pub config_file: PathBuf,
}

impl LibraryPaths {
    pub fn ensure_initialized(root: impl AsRef<Path>) -> anyhow::Result<(Self, LibraryConfig)> {
        // 与文件选择框返回的绝对路径统一，库内附件仍可保存为相对路径。
        let root = std::path::absolute(root)?;
        fs::create_dir_all(&root)?;

        let config_file = root.join(CONFIG_FILENAME);
        let config: LibraryConfig = if config_file.exists() {
            let raw = fs::read_to_string(&config_file)?;
            serde_json::from_str(&raw)?
        } else {
            let cfg = LibraryConfig::default();
            let raw = serde_json::to_string_pretty(&cfg)?;
            fs::write(&config_file, raw)?;
            cfg
        };

        let cache = root.join(DIR_CACHE);
        let indexes = root.join(DIR_INDEXES);
        let paths = Self {
            items: root.join(DIR_ITEMS),
            groups: root.join(DIR_GROUPS),
            subjects: root.join(DIR_SUBJECTS),
            storage: root.join(&config.storage_root),
            cache_extracted: cache.join("extracted_text"),
            cache,
            tags_db: indexes.join("tags.sqlite"),
            indexes,
            citation_styles_file: root.join(CITATION_STYLES_FILENAME),
            config_file,
            root,
        };

        fs::create_dir_all(&paths.items)?;
        fs::create_dir_all(&paths.groups)?;
        fs::create_dir_all(&paths.subjects)?;
        fs::create_dir_all(&paths.storage)?;
        fs::create_dir_all(&paths.cache_extracted)?;
        fs::create_dir_all(&paths.indexes)?;

        Ok((paths, config))
    }
}
