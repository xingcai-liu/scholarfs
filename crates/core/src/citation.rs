use crate::models::{Author, Item, ItemType};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::Path;

/// 支持的复制/导出引文格式
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CitationFormat {
    Apa,
    Mla,
    Chicago,
    GbT7714,
    BibTeX,
    Ris,
}

impl CitationFormat {
    pub const ALL: [CitationFormat; 6] = [
        CitationFormat::Apa,
        CitationFormat::Mla,
        CitationFormat::Chicago,
        CitationFormat::GbT7714,
        CitationFormat::BibTeX,
        CitationFormat::Ris,
    ];

    pub fn label(self) -> &'static str {
        match self {
            CitationFormat::Apa => "APA",
            CitationFormat::Mla => "MLA",
            CitationFormat::Chicago => "Chicago",
            CitationFormat::GbT7714 => "GB/T 7714",
            CitationFormat::BibTeX => "BibTeX",
            CitationFormat::Ris => "RIS",
        }
    }

    /// 导出文件的默认扩展名
    pub fn file_extension(self) -> &'static str {
        match self {
            CitationFormat::BibTeX => "bib",
            CitationFormat::Ris => "ris",
            _ => "txt",
        }
    }

    /// 系统文件选择框里显示的类型描述
    pub fn file_label(self) -> &'static str {
        match self {
            CitationFormat::BibTeX => "BibTeX 文献库",
            CitationFormat::Ris => "RIS 文献库",
            _ => "纯文本引文",
        }
    }

    /// 写入 config.json 的键名
    pub fn storage_key(self) -> &'static str {
        match self {
            CitationFormat::Apa => "apa",
            CitationFormat::Mla => "mla",
            CitationFormat::Chicago => "chicago",
            CitationFormat::GbT7714 => "gbt7714",
            CitationFormat::BibTeX => "bibtex",
            CitationFormat::Ris => "ris",
        }
    }
}

/// 未指定或无法识别默认格式时回落的键名
pub const DEFAULT_STYLE_KEY: &str = "apa";

/// 文献库根目录 `citation_styles.json` 中的自定义引文格式
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomCitationStyle {
    /// 稳定的配置键，需唯一且不能与内置格式冲突
    pub key: String,
    /// 下拉框与导出对话框中显示的名称
    pub label: String,
    /// 导出文件扩展名
    #[serde(default = "default_custom_extension")]
    pub file_extension: String,
    /// 导出文件类型描述
    #[serde(default = "default_custom_file_label")]
    pub file_label: String,
    /// 占位符模板，例如 `{authors} ({year}). {title}. {venue}.`
    pub template: String,
    /// 文内引文模板，例如 `({first_author}, {year})`；含 `{index}` 时按数字编号制处理
    #[serde(default)]
    pub in_text_template: String,
}

fn default_custom_extension() -> String {
    "txt".to_string()
}

fn default_custom_file_label() -> String {
    "纯文本引文".to_string()
}

/// `citation_styles.json` 的文件结构
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CitationStylesFile {
    #[serde(default)]
    pub styles: Vec<CustomCitationStyle>,
}

/// 内置与自定义格式的统一视图
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CitationStyle {
    pub key: String,
    pub label: String,
    pub file_extension: String,
    pub file_label: String,
    builtin: Option<CitationFormat>,
    template: Option<String>,
    in_text_template: Option<String>,
}

impl CitationStyle {
    pub fn builtin(format: CitationFormat) -> Self {
        Self {
            key: format.storage_key().to_string(),
            label: format.label().to_string(),
            file_extension: format.file_extension().to_string(),
            file_label: format.file_label().to_string(),
            builtin: Some(format),
            template: None,
            in_text_template: None,
        }
    }

    pub fn custom(style: CustomCitationStyle) -> Self {
        let in_text_template = style.in_text_template.trim().to_string();
        Self {
            key: style.key,
            label: style.label,
            file_extension: style.file_extension,
            file_label: style.file_label,
            builtin: None,
            template: Some(style.template),
            in_text_template: if in_text_template.is_empty() {
                None
            } else {
                Some(in_text_template)
            },
        }
    }

    pub fn is_builtin(&self) -> bool {
        self.builtin.is_some()
    }

    /// 按当前格式格式化多条文献，条目之间以空行分隔
    pub fn format_items(&self, items: &[&Item]) -> String {
        match self.builtin {
            Some(format) => format_items(items, format),
            None => format_template_items(items, self.template.as_deref().unwrap_or_default()),
        }
    }

    /// 是否支持文内引文：BibTeX / RIS 是整库交换格式，没有文内引文
    pub fn supports_in_text(&self) -> bool {
        !matches!(
            self.builtin,
            Some(CitationFormat::BibTeX) | Some(CitationFormat::Ris)
        )
    }

    /// 数字编号制（文内引文显示编号而不是作者-年份）
    pub fn is_numeric(&self) -> bool {
        match self.builtin {
            Some(CitationFormat::GbT7714) => true,
            Some(_) => false,
            None => self
                .in_text_template
                .as_deref()
                .is_some_and(|template| template.contains("{index}")),
        }
    }

    /// 渲染一组文内引文；`number` 是该文献在文档中的编号（数字制使用）
    pub fn format_in_text(&self, entries: &[(&Item, usize)]) -> String {
        if entries.is_empty() {
            return String::new();
        }
        match self.builtin {
            Some(CitationFormat::BibTeX | CitationFormat::Ris) => String::new(),
            Some(format) => builtin_in_text(format, entries),
            None => custom_in_text(self.in_text_template.as_deref().unwrap_or_default(), entries),
        }
    }

    /// 按给定编号渲染文献列表，条目之间以空行分隔
    pub fn format_numbered_items(&self, entries: &[(&Item, usize)]) -> String {
        let total = entries.len();
        entries
            .iter()
            .map(|(item, number)| match self.builtin {
                Some(CitationFormat::GbT7714) => gb_item(item, true, *number),
                Some(format) => text_item(item, format, false, *number),
                None => render_template_item(
                    self.template.as_deref().unwrap_or_default(),
                    item,
                    *number,
                    total,
                ),
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    }
}

/// 全部内置格式，顺序与设置下拉框一致
pub fn builtin_styles() -> Vec<CitationStyle> {
    CitationFormat::ALL
        .into_iter()
        .map(CitationStyle::builtin)
        .collect()
}

/// 读取并校验自定义格式；缺失文件视为没有自定义格式
pub fn load_custom_styles(path: &Path) -> anyhow::Result<Vec<CustomCitationStyle>> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let raw = fs::read_to_string(path)
        .map_err(|err| anyhow::anyhow!("读取 {} 失败：{err}", path.display()))?;
    let file: CitationStylesFile = serde_json::from_str(&raw)
        .map_err(|err| anyhow::anyhow!("解析 {} 失败：{err}", path.display()))?;

    let builtin_keys: HashSet<&str> = CitationFormat::ALL
        .iter()
        .map(|format| format.storage_key())
        .collect();
    let mut seen = HashSet::new();
    let mut styles = Vec::new();
    for style in file.styles {
        let CustomCitationStyle {
            key,
            label,
            file_extension,
            file_label,
            template,
            in_text_template,
        } = style;
        let key = key.trim().to_lowercase();
        if key.is_empty() {
            eprintln!("忽略自定义引文格式：key 不能为空");
            continue;
        }
        if builtin_keys.contains(key.as_str()) {
            eprintln!("忽略自定义引文格式「{key}」：key 与内置格式冲突");
            continue;
        }
        if !seen.insert(key.clone()) {
            eprintln!("忽略自定义引文格式「{key}」：key 重复");
            continue;
        }
        let template = template.trim().to_string();
        if template.is_empty() {
            eprintln!("忽略自定义引文格式「{key}」：template 不能为空");
            continue;
        }
        let label = if label.trim().is_empty() {
            key.clone()
        } else {
            label.trim().to_string()
        };
        let file_extension = file_extension.trim().trim_start_matches('.').to_string();
        let file_extension = if file_extension.is_empty() {
            default_custom_extension()
        } else {
            file_extension
        };
        let file_label = if file_label.trim().is_empty() {
            default_custom_file_label()
        } else {
            file_label.trim().to_string()
        };
        styles.push(CustomCitationStyle {
            key,
            label,
            file_extension,
            file_label,
            template,
            in_text_template: in_text_template.trim().to_string(),
        });
    }
    Ok(styles)
}

/// 使用占位符模板格式化多条文献
pub fn format_template_items(items: &[&Item], template: &str) -> String {
    items
        .iter()
        .enumerate()
        .map(|(index, item)| render_template_item(template, item, index + 1, items.len()))
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// 作者-年份制的文献列表顺序：首位作者姓氏 → 年份 → 标题
pub fn sort_items_for_bibliography(items: &mut [&Item]) {
    items.sort_by_key(|item| {
        (
            item.authors
                .first()
                .map(author_surname)
                .unwrap_or_default()
                .to_lowercase(),
            item.year.unwrap_or(i32::MAX),
            item.title.trim().to_lowercase(),
        )
    });
}

fn builtin_in_text(format: CitationFormat, entries: &[(&Item, usize)]) -> String {
    match format {
        CitationFormat::GbT7714 => {
            let numbers = entries.iter().map(|(_, number)| *number).collect::<Vec<_>>();
            format!("[{}]", compress_numbers(&numbers))
        }
        CitationFormat::Apa => format!(
            "({})",
            entries
                .iter()
                .map(|(item, _)| format!(
                    "{}, {}",
                    in_text_authors(item, format),
                    in_text_year(item)
                ))
                .collect::<Vec<_>>()
                .join("; ")
        ),
        CitationFormat::Mla => format!(
            "({})",
            entries
                .iter()
                .map(|(item, _)| in_text_authors(item, format))
                .collect::<Vec<_>>()
                .join("; ")
        ),
        CitationFormat::Chicago => format!(
            "({})",
            entries
                .iter()
                .map(|(item, _)| format!(
                    "{} {}",
                    in_text_authors(item, format),
                    in_text_year(item)
                ))
                .collect::<Vec<_>>()
                .join("; ")
        ),
        _ => String::new(),
    }
}

fn custom_in_text(template: &str, entries: &[(&Item, usize)]) -> String {
    let template = template.trim();
    let template = if template.is_empty() {
        "({first_author}, {year})"
    } else {
        template
    };
    let (opening, closing, core) = split_wrapper(template);
    if core.contains("{index}") {
        let numbers = entries.iter().map(|(_, number)| *number).collect::<Vec<_>>();
        let inner = core.replace("{index}", &compress_numbers(&numbers));
        return match (opening, closing) {
            (Some(open), Some(close)) => format!("{open}{inner}{close}"),
            _ => inner,
        };
    }
    let parts = entries
        .iter()
        .map(|(item, number)| render_in_text_template(core, item, *number))
        .collect::<Vec<_>>()
        .join("; ");
    match (opening, closing) {
        (Some(open), Some(close)) => format!("{open}{parts}{close}"),
        _ => parts,
    }
}

/// 拆掉模板最外层的括号，多条引文共用一对外层括号
fn split_wrapper(template: &str) -> (Option<char>, Option<char>, &str) {
    let bytes = template.as_bytes();
    if bytes.len() >= 2 {
        let first = bytes[0];
        let last = bytes[bytes.len() - 1];
        if matches!((first, last), (b'(', b')') | (b'[', b']')) {
            return (
                Some(first as char),
                Some(last as char),
                &template[1..template.len() - 1],
            );
        }
    }
    (None, None, template)
}

fn render_in_text_template(template: &str, item: &Item, number: usize) -> String {
    let replacements = [
        (
            "{first_author}",
            item.authors
                .first()
                .map(author_surname)
                .unwrap_or_else(|| "Anonymous".to_string()),
        ),
        ("{authors}", in_text_authors(item, CitationFormat::Apa)),
        ("{year}", in_text_year(item)),
        ("{index}", number.to_string()),
        ("{title}", item.title.trim().to_string()),
    ];
    let mut text = template.to_string();
    for (token, value) in replacements {
        text = text.replace(token, &value);
    }
    text
}

fn in_text_authors(item: &Item, format: CitationFormat) -> String {
    let names = &item.authors;
    match names.len() {
        0 => "Anonymous".to_string(),
        1 => author_surname(&names[0]),
        2 => {
            let separator = if matches!(format, CitationFormat::Apa) {
                " & "
            } else {
                " and "
            };
            format!(
                "{}{separator}{}",
                author_surname(&names[0]),
                author_surname(&names[1])
            )
        }
        _ => format!("{} et al.", author_surname(&names[0])),
    }
}

fn author_surname(author: &Author) -> String {
    if author.last.trim().is_empty() {
        author.first.trim().to_string()
    } else {
        author.last.trim().to_string()
    }
}

fn in_text_year(item: &Item) -> String {
    item.year
        .map(|year| year.to_string())
        .unwrap_or_else(|| "n.d.".to_string())
}

/// 把编号压缩成 `1,2` / `1-3` 形式，得到 `[1-3, 5]` 这样的文内引文
fn compress_numbers(numbers: &[usize]) -> String {
    let mut sorted = numbers.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    let mut parts: Vec<String> = Vec::new();
    let mut index = 0;
    while index < sorted.len() {
        let start = sorted[index];
        let mut end = start;
        while index + 1 < sorted.len() && sorted[index + 1] == end + 1 {
            index += 1;
            end = sorted[index];
        }
        if end >= start + 2 {
            parts.push(format!("{start}-{end}"));
        } else if end == start + 1 {
            parts.push(start.to_string());
            parts.push(end.to_string());
        } else {
            parts.push(start.to_string());
        }
        index += 1;
    }
    parts.join(",")
}

fn render_template_item(template: &str, item: &Item, number: usize, total: usize) -> String {
    let publication = &item.publication;
    let replacements = [
        ("{index}", number.to_string()),
        ("{count}", total.to_string()),
        (
            "{authors_full}",
            item.authors
                .iter()
                .map(full_name)
                .filter(|name| !name.is_empty())
                .collect::<Vec<_>>()
                .join(", "),
        ),
        (
            "{authors_last_first}",
            item.authors
                .iter()
                .map(last_first)
                .filter(|name| !name.is_empty())
                .collect::<Vec<_>>()
                .join("; "),
        ),
        ("{authors}", apa_authors(&item.authors)),
        (
            "{first_author}",
            item.authors.first().map(last_first).unwrap_or_default(),
        ),
        ("{title}", item.title.trim().to_string()),
        (
            "{year}",
            item.year
                .map(|year| year.to_string())
                .unwrap_or_else(|| "n.d.".to_string()),
        ),
        ("{venue}", item.venue.trim().to_string()),
        ("{volume}", publication.volume.trim().to_string()),
        ("{issue}", publication.issue.trim().to_string()),
        ("{pages}", publication.pages.trim().to_string()),
        ("{publisher}", publication.publisher.trim().to_string()),
        ("{place}", publication.place.trim().to_string()),
        ("{edition}", publication.edition.trim().to_string()),
        ("{series}", publication.series.trim().to_string()),
        ("{series_number}", publication.series_number.trim().to_string()),
        (
            "{journal_abbreviation}",
            publication.journal_abbreviation.trim().to_string(),
        ),
        ("{issn}", publication.issn.trim().to_string()),
        ("{isbn}", publication.isbn.trim().to_string()),
        ("{language}", publication.language.trim().to_string()),
        (
            "{doi}",
            item.identifiers
                .get("doi")
                .map(|doi| normalize_doi(doi))
                .unwrap_or_default(),
        ),
        ("{doi_url}", doi_link(item).unwrap_or_default()),
        (
            "{url}",
            item.identifiers
                .get("url")
                .map(|url| url.trim().to_string())
                .unwrap_or_default(),
        ),
        ("{type}", item_type_name(&item.item_type).to_string()),
        ("{keywords}", item.keywords.join(", ")),
        ("{abstract}", item.abstract_text.trim().to_string()),
        ("{notes}", item.notes.trim().to_string()),
    ];

    let mut text = template.to_string();
    for (token, value) in replacements {
        text = text.replace(token, &value);
    }
    clean_template_text(&text)
}

/// 清理缺失字段留下的空括号、重复标点和多余空格
fn clean_template_text(text: &str) -> String {
    let mut lines = Vec::new();
    for raw in text.lines() {
        let mut line = raw.split_whitespace().collect::<Vec<_>>().join(" ");
        for punctuation in [",", ".", ";", ":", ")", "]", "}", "?", "!"] {
            line = line.replace(&format!(" {punctuation}"), punctuation);
        }
        loop {
            let previous = line.clone();
            for (from, to) in [
                ("()", ""),
                ("( )", ""),
                ("[]", ""),
                ("[ ]", ""),
                (",,", ","),
                (", ,", ","),
                (";;", ";"),
                ("; ;", ";"),
                (",.", "."),
                (", .", "."),
                (",:", ":"),
                (":.", "."),
                (": .", "."),
                ("..", "."),
                (" ,", ","),
                (" ;", ";"),
                (" :", ":"),
            ] {
                line = line.replace(from, to);
            }
            if line == previous {
                break;
            }
        }
        let line = line
            .trim()
            .trim_start_matches(|ch: char| {
                matches!(ch, ',' | ';' | ':' | '.' | '-' | '–' | '—')
            })
            .trim();
        let line = line
            .trim_end_matches(|ch: char| matches!(ch, ',' | ';' | ':'))
            .trim();
        if !line.is_empty() {
            lines.push(line.to_string());
        }
    }
    lines.join("\n")
}

fn item_type_name(item_type: &ItemType) -> &'static str {
    match item_type {
        ItemType::JournalArticle => "期刊论文",
        ItemType::ConferencePaper => "会议论文",
        ItemType::Preprint => "预印本",
        ItemType::Book => "图书",
        ItemType::Dataset => "数据集",
        ItemType::Software => "软件",
        ItemType::Report => "报告",
        ItemType::Other => "其他",
    }
}

/// 把多条文献格式化为目标引文格式，条目之间以空行分隔
pub fn format_items(items: &[&Item], format: CitationFormat) -> String {
    match format {
        CitationFormat::BibTeX => items
            .iter()
            .map(|item| bibtex_item(item))
            .collect::<Vec<_>>()
            .join("\n\n"),
        CitationFormat::Ris => items
            .iter()
            .map(|item| ris_item(item))
            .collect::<Vec<_>>()
            .join("\n\n"),
        _ => items
            .iter()
            .enumerate()
            .map(|(index, item)| text_item(item, format, items.len() > 1, index + 1))
            .collect::<Vec<_>>()
            .join("\n\n"),
    }
}

fn text_item(item: &Item, format: CitationFormat, numbered: bool, number: usize) -> String {
    match format {
        CitationFormat::Apa => apa_item(item),
        CitationFormat::Mla => mla_item(item),
        CitationFormat::Chicago => chicago_item(item),
        CitationFormat::GbT7714 => gb_item(item, numbered, number),
        _ => String::new(),
    }
}

fn apa_item(item: &Item) -> String {
    let authors = apa_authors(&item.authors);
    let year = item
        .year
        .map(|year| year.to_string())
        .unwrap_or_else(|| "n.d.".to_string());
    let title = trim_period(&item.title);
    let mut text = if authors.is_empty() {
        format!("{title}. ({year}).")
    } else {
        format!("{authors} ({year}). {title}.")
    };

    let mut source = item.venue.trim().to_string();
    let publication = &item.publication;
    if !publication.volume.trim().is_empty() {
        source.push_str(&format!(", {}", publication.volume.trim()));
    }
    if !publication.issue.trim().is_empty() {
        source.push_str(&format!("({})", publication.issue.trim()));
    }
    if !publication.pages.trim().is_empty() {
        source.push_str(&format!(", {}", publication.pages.trim()));
    }
    if !source.trim().is_empty() {
        text.push(' ');
        text.push_str(source.trim());
        text.push('.');
    }
    if let Some(link) = doi_link(item) {
        text.push(' ');
        text.push_str(&link);
    }
    text
}

fn mla_item(item: &Item) -> String {
    let authors = mla_authors(&item.authors);
    let title = trim_period(&item.title);
    let mut text = if authors.is_empty() {
        format!("\"{title}.\"")
    } else {
        format!("{authors} \"{title}.\"")
    };

    let publication = &item.publication;
    let mut parts = Vec::new();
    if !item.venue.trim().is_empty() {
        parts.push(item.venue.trim().to_string());
    }
    if !publication.volume.trim().is_empty() {
        parts.push(format!("vol. {}", publication.volume.trim()));
    }
    if !publication.issue.trim().is_empty() {
        parts.push(format!("no. {}", publication.issue.trim()));
    }
    if let Some(year) = item.year {
        parts.push(year.to_string());
    }
    if !publication.pages.trim().is_empty() {
        let pages = publication.pages.trim();
        parts.push(if pages.contains('-') {
            format!("pp. {pages}")
        } else {
            format!("p. {pages}")
        });
    }
    if !parts.is_empty() {
        text.push(' ');
        text.push_str(&parts.join(", "));
        text.push('.');
    }
    if let Some(link) = doi_link(item) {
        text.push(' ');
        text.push_str(&link);
        text.push('.');
    }
    text
}

fn chicago_item(item: &Item) -> String {
    let authors = chicago_authors(&item.authors);
    let title = trim_period(&item.title);
    let year = item
        .year
        .map(|year| year.to_string())
        .unwrap_or_else(|| "n.d.".to_string());
    let is_article = matches!(
        item.item_type,
        ItemType::JournalArticle | ItemType::ConferencePaper | ItemType::Preprint
    );

    let mut text = String::new();
    if !authors.is_empty() {
        text.push_str(&authors);
        text.push(' ');
    }
    if is_article {
        text.push_str(&format!("\"{title}.\" {year}."));
    } else {
        text.push_str(&format!("{title}. {year}."));
    }

    let publication = &item.publication;
    if is_article && !item.venue.trim().is_empty() {
        let mut source = item.venue.trim().to_string();
        if !publication.volume.trim().is_empty() {
            source.push_str(&format!(" {}", publication.volume.trim()));
        }
        if !publication.issue.trim().is_empty() {
            source.push_str(&format!(" ({})", publication.issue.trim()));
        }
        if !publication.pages.trim().is_empty() {
            source.push_str(&format!(": {}", publication.pages.trim()));
        } else {
            source.push('.');
        }
        text.push(' ');
        text.push_str(&source);
    } else if !is_article {
        let mut source = String::new();
        if !publication.place.trim().is_empty() {
            source.push_str(publication.place.trim());
            source.push_str(": ");
        }
        if !publication.publisher.trim().is_empty() {
            source.push_str(publication.publisher.trim());
        }
        if !source.is_empty() {
            text.push(' ');
            text.push_str(&source);
            text.push('.');
        }
    }
    if let Some(link) = doi_link(item) {
        text.push(' ');
        text.push_str(&link);
        text.push('.');
    }
    text
}

fn gb_item(item: &Item, numbered: bool, number: usize) -> String {
    let authors = gb_authors(&item.authors);
    let title = trim_period(&item.title);
    let marker = gb_type_marker(&item.item_type);
    let mut text = if authors.is_empty() {
        format!("{title}[{marker}]")
    } else {
        format!("{authors}. {title}[{marker}]")
    };

    let publication = &item.publication;
    let mut parts = Vec::new();
    if !item.venue.trim().is_empty() {
        parts.push(item.venue.trim().to_string());
    }
    if let Some(year) = item.year {
        parts.push(year.to_string());
    }
    if !publication.volume.trim().is_empty() {
        parts.push(publication.volume.trim().to_string());
    }
    let issue = if publication.issue.trim().is_empty() {
        String::new()
    } else {
        format!("({})", publication.issue.trim())
    };
    if !issue.is_empty() {
        if let Some(last) = parts.last_mut() {
            last.push_str(&issue);
        } else {
            parts.push(issue);
        }
    }
    if !publication.pages.trim().is_empty() {
        if let Some(last) = parts.last_mut() {
            last.push_str(&format!(": {}", publication.pages.trim()));
        } else {
            parts.push(publication.pages.trim().to_string());
        }
    }
    if !publication.publisher.trim().is_empty() {
        parts.push(publication.publisher.trim().to_string());
    }
    if !publication.place.trim().is_empty() {
        if let Some(last) = parts.last_mut() {
            last.push_str(&format!(": {}", publication.place.trim()));
        } else {
            parts.push(publication.place.trim().to_string());
        }
    }
    if !parts.is_empty() {
        text.push_str(", ");
        text.push_str(&parts.join(", "));
        text.push('.');
    }
    if let Some(doi) = item.identifiers.get("doi") {
        let doi = normalize_doi(doi);
        if !doi.is_empty() {
            text.push_str(&format!(" DOI:{doi}."));
        }
    }
    if numbered {
        format!("[{number}] {text}")
    } else {
        text
    }
}

fn bibtex_item(item: &Item) -> String {
    let entry_type = match item.item_type {
        ItemType::JournalArticle => "article",
        ItemType::ConferencePaper => "inproceedings",
        ItemType::Book => "book",
        ItemType::Report => "techreport",
        _ => "misc",
    };
    let key = bibtex_key(item);
    let mut fields: Vec<(&str, String)> = Vec::new();
    fields.push(("title", item.title.trim().to_string()));
    if !item.authors.is_empty() {
        fields.push((
            "author",
            item.authors
                .iter()
                .map(|author| {
                    if author.last.trim().is_empty() {
                        author.first.trim().to_string()
                    } else if author.first.trim().is_empty() {
                        author.last.trim().to_string()
                    } else {
                        format!("{}, {}", author.last.trim(), author.first.trim())
                    }
                })
                .collect::<Vec<_>>()
                .join(" and "),
        ));
    }
    if let Some(year) = item.year {
        fields.push(("year", year.to_string()));
    }
    match item.item_type {
        ItemType::JournalArticle | ItemType::Preprint => {
            if !item.venue.trim().is_empty() {
                fields.push(("journal", item.venue.trim().to_string()));
            }
        }
        ItemType::ConferencePaper => {
            if !item.venue.trim().is_empty() {
                fields.push(("booktitle", item.venue.trim().to_string()));
            }
        }
        _ => {}
    }
    let publication = &item.publication;
    for (name, value) in [
        ("volume", &publication.volume),
        ("number", &publication.issue),
        ("publisher", &publication.publisher),
        ("address", &publication.place),
        ("edition", &publication.edition),
        ("series", &publication.series),
        ("issn", &publication.issn),
        ("isbn", &publication.isbn),
        ("language", &publication.language),
    ] {
        if !value.trim().is_empty() {
            fields.push((name, value.trim().to_string()));
        }
    }
    if !publication.pages.trim().is_empty() {
        let pages = publication.pages.trim();
        fields.push((
            "pages",
            if pages.contains("--") {
                pages.to_string()
            } else {
                pages.replace('-', "--")
            },
        ));
    }
    if let Some(doi) = item.identifiers.get("doi") {
        let doi = normalize_doi(doi);
        if !doi.is_empty() {
            fields.push(("doi", doi));
        }
    }
    if let Some(url) = item.identifiers.get("url")
        && !url.trim().is_empty()
    {
        fields.push(("url", url.trim().to_string()));
    }
    if !item.keywords.is_empty() {
        fields.push(("keywords", item.keywords.join(", ")));
    }
    if !item.abstract_text.trim().is_empty() {
        fields.push(("abstract", item.abstract_text.trim().to_string()));
    }

    let body = fields
        .into_iter()
        .map(|(name, value)| format!("  {name} = {{{value}}},"))
        .collect::<Vec<_>>()
        .join("\n");
    format!("@{entry_type}{{{key},\n{body}\n}}")
}

fn ris_item(item: &Item) -> String {
    let ty = match item.item_type {
        ItemType::JournalArticle => "JOUR",
        ItemType::ConferencePaper => "CONF",
        ItemType::Book => "BOOK",
        ItemType::Report => "RPRT",
        ItemType::Preprint => "UNPB",
        ItemType::Dataset => "DATA",
        ItemType::Software => "COMP",
        ItemType::Other => "GEN",
    };
    let mut lines = vec![format!("TY  - {ty}")];
    for author in &item.authors {
        if author.last.trim().is_empty() {
            lines.push(format!("AU  - {}", author.first.trim()));
        } else {
            lines.push(format!(
                "AU  - {}, {}",
                author.last.trim(),
                author.first.trim()
            ));
        }
    }
    lines.push(format!("TI  - {}", item.title.trim()));
    if !item.venue.trim().is_empty() {
        lines.push(format!("JO  - {}", item.venue.trim()));
    }
    if let Some(year) = item.year {
        lines.push(format!("PY  - {year}"));
    }
    let publication = &item.publication;
    if !publication.volume.trim().is_empty() {
        lines.push(format!("VL  - {}", publication.volume.trim()));
    }
    if !publication.issue.trim().is_empty() {
        lines.push(format!("IS  - {}", publication.issue.trim()));
    }
    if !publication.pages.trim().is_empty() {
        let pages = publication.pages.trim();
        let (start, end) = pages
            .split_once('-')
            .map(|(start, end)| (start.trim(), end.trim()))
            .unwrap_or((pages, ""));
        lines.push(format!("SP  - {start}"));
        if !end.is_empty() {
            lines.push(format!("EP  - {end}"));
        }
    }
    for (tag, value) in [
        ("PB", &publication.publisher),
        ("CY", &publication.place),
        ("LA", &publication.language),
    ] {
        if !value.trim().is_empty() {
            lines.push(format!("{tag}  - {}", value.trim()));
        }
    }
    let serial = if !publication.issn.trim().is_empty() {
        &publication.issn
    } else {
        &publication.isbn
    };
    if !serial.trim().is_empty() {
        lines.push(format!("SN  - {}", serial.trim()));
    }
    if let Some(doi) = item.identifiers.get("doi") {
        let doi = normalize_doi(doi);
        if !doi.is_empty() {
            lines.push(format!("DO  - {doi}"));
        }
    }
    if let Some(url) = item.identifiers.get("url")
        && !url.trim().is_empty()
    {
        lines.push(format!("UR  - {}", url.trim()));
    }
    if !item.abstract_text.trim().is_empty() {
        lines.push(format!("AB  - {}", item.abstract_text.trim()));
    }
    for keyword in &item.keywords {
        lines.push(format!("KW  - {keyword}"));
    }
    if !item.notes.trim().is_empty() {
        lines.push(format!("N1  - {}", item.notes.trim()));
    }
    lines.push("ER  - ".to_string());
    lines.join("\n")
}

fn apa_authors(authors: &[Author]) -> String {
    let names: Vec<String> = authors.iter().map(apa_name).collect();
    match names.len() {
        0 => String::new(),
        1 => names[0].clone(),
        2 => format!("{}, & {}", names[0], names[1]),
        count if count <= 20 => format!(
            "{}, & {}",
            names[..count - 1].join(", "),
            names[count - 1]
        ),
        count => format!("{}, ... {}", names[..19].join(", "), names[count - 1]),
    }
}

fn apa_name(author: &Author) -> String {
    if author.last.trim().is_empty() {
        return author.first.trim().to_string();
    }
    if author.first.trim().is_empty() {
        return author.last.trim().to_string();
    }
    format!("{}, {}", author.last.trim(), initials(&author.first))
}

fn mla_authors(authors: &[Author]) -> String {
    match authors.len() {
        0 => String::new(),
        1 => format!("{}.", last_first(&authors[0])),
        2 => format!(
            "{}, and {}.",
            last_first(&authors[0]),
            full_name(&authors[1])
        ),
        _ => format!("{}, et al.", last_first(&authors[0])),
    }
}

fn chicago_authors(authors: &[Author]) -> String {
    match authors.len() {
        0 => String::new(),
        1 => format!("{}.", last_first(&authors[0])),
        2 => format!(
            "{}, and {}.",
            last_first(&authors[0]),
            full_name(&authors[1])
        ),
        _ => format!("{}, et al.", last_first(&authors[0])),
    }
}

fn gb_authors(authors: &[Author]) -> String {
    let names: Vec<String> = authors.iter().map(gb_name).collect();
    if names.len() > 3 {
        format!("{}, 等", names[..3].join(", "))
    } else {
        names.join(", ")
    }
}

fn gb_name(author: &Author) -> String {
    let last = author.last.trim();
    let first = author.first.trim();
    if last.is_empty() {
        return first.to_string();
    }
    if first.is_empty() {
        return last.to_uppercase();
    }
    format!("{} {}", last.to_uppercase(), compact_initials(first))
}

fn last_first(author: &Author) -> String {
    if author.last.trim().is_empty() {
        author.first.trim().to_string()
    } else if author.first.trim().is_empty() {
        author.last.trim().to_string()
    } else {
        format!("{}, {}", author.last.trim(), author.first.trim())
    }
}

fn full_name(author: &Author) -> String {
    format!("{} {}", author.first.trim(), author.last.trim())
        .trim()
        .to_string()
}

fn initials(given: &str) -> String {
    given
        .split_whitespace()
        .filter_map(|part| part.chars().next())
        .map(|ch| format!("{}.", ch.to_uppercase()))
        .collect::<Vec<_>>()
        .join(" ")
}

fn compact_initials(given: &str) -> String {
    given
        .split_whitespace()
        .filter_map(|part| part.chars().next())
        .map(|ch| ch.to_uppercase().to_string())
        .collect::<Vec<_>>()
        .join(" ")
}

fn bibtex_key(item: &Item) -> String {
    if !item.citekey.trim().is_empty() {
        return item.citekey.trim().to_string();
    }
    let author = item
        .authors
        .first()
        .map(|author| {
            if author.last.trim().is_empty() {
                author.first.trim()
            } else {
                author.last.trim()
            }
        })
        .unwrap_or("item");
    let word = item
        .title
        .split_whitespace()
        .find(|word| word.chars().any(|ch| ch.is_alphabetic()))
        .unwrap_or("untitled");
    let key: String = format!(
        "{}{}{}",
        author.to_lowercase(),
        item.year.map(|year| year.to_string()).unwrap_or_default(),
        word
    )
    .to_lowercase()
    .chars()
    .filter(|ch| ch.is_ascii_alphanumeric())
    .collect();
    if key.is_empty() {
        format!("item{}", item.year.unwrap_or_default())
    } else {
        key
    }
}

fn gb_type_marker(item_type: &ItemType) -> &'static str {
    match item_type {
        ItemType::JournalArticle | ItemType::Preprint => "J",
        ItemType::ConferencePaper => "C",
        ItemType::Book => "M",
        ItemType::Report => "R",
        ItemType::Dataset => "DS",
        ItemType::Software => "CP",
        ItemType::Other => "Z",
    }
}

fn doi_link(item: &Item) -> Option<String> {
    item.identifiers
        .get("doi")
        .map(|doi| normalize_doi(doi))
        .filter(|doi| !doi.is_empty())
        .map(|doi| format!("https://doi.org/{doi}"))
}

fn normalize_doi(value: &str) -> String {
    value
        .trim()
        .trim_start_matches("https://doi.org/")
        .trim_start_matches("http://doi.org/")
        .trim_start_matches("doi:")
        .trim()
        .to_string()
}

fn trim_period(value: &str) -> String {
    value.trim().trim_end_matches('.').trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{Item, ItemType, Publication};

    fn sample_item() -> Item {
        let mut item = Item::new("Attention Is All You Need", ItemType::JournalArticle);
        item.authors = vec![
            Author {
                first: "Ashish".to_string(),
                last: "Vaswani".to_string(),
                orcid: None,
            },
            Author {
                first: "Noam".to_string(),
                last: "Shazeer".to_string(),
                orcid: None,
            },
        ];
        item.year = Some(2017);
        item.venue = "NeurIPS".to_string();
        item.publication = Publication {
            volume: "30".to_string(),
            issue: "2".to_string(),
            pages: "5998-6008".to_string(),
            publisher: "Curran Associates".to_string(),
            place: "New York".to_string(),
            ..Default::default()
        };
        item.identifiers
            .insert("doi".to_string(), "10.5555/attention".to_string());
        item.keywords = vec!["transformer".to_string()];
        item
    }

    #[test]
    fn formats_common_citation_styles() {
        let item = sample_item();
        let items = vec![&item];

        let apa = format_items(&items, CitationFormat::Apa);
        assert!(apa.contains("Vaswani, A., & Shazeer, N. (2017)."));
        assert!(apa.contains("NeurIPS, 30(2), 5998-6008."));
        assert!(apa.contains("https://doi.org/10.5555/attention"));

        let mla = format_items(&items, CitationFormat::Mla);
        assert!(mla.contains("Vaswani, Ashish, and Noam Shazeer."));
        assert!(mla.contains("vol. 30, no. 2"));

        let gb = format_items(&items, CitationFormat::GbT7714);
        assert!(gb.contains("VASWANI A, SHAZEER N. Attention Is All You Need[J],"));
        assert!(gb.contains("2017, 30(2): 5998-6008"));

        let bibtex = format_items(&items, CitationFormat::BibTeX);
        assert!(bibtex.starts_with("@article{vaswani2017attention,"));
        assert!(bibtex.contains("pages = {5998--6008}"));
        assert!(bibtex.contains("doi = {10.5555/attention}"));

        let ris = format_items(&items, CitationFormat::Ris);
        assert!(ris.contains("TY  - JOUR"));
        assert!(ris.contains("SP  - 5998"));
        assert!(ris.contains("EP  - 6008"));
        assert!(ris.ends_with("ER  - "));
    }

    #[test]
    fn renders_in_text_citations() {
        let first = sample_item();
        let mut second = sample_item();
        second.title = "BERT".to_string();
        second.year = Some(2019);
        second.authors = vec![Author {
            first: "Jacob".to_string(),
            last: "Devlin".to_string(),
            orcid: None,
        }];

        let apa = CitationStyle::builtin(CitationFormat::Apa);
        assert_eq!(
            apa.format_in_text(&[(&first, 1)]),
            "(Vaswani & Shazeer, 2017)"
        );
        assert_eq!(
            apa.format_in_text(&[(&first, 1), (&second, 2)]),
            "(Vaswani & Shazeer, 2017; Devlin, 2019)"
        );

        let mla = CitationStyle::builtin(CitationFormat::Mla);
        assert_eq!(mla.format_in_text(&[(&first, 1)]), "(Vaswani and Shazeer)");

        let chicago = CitationStyle::builtin(CitationFormat::Chicago);
        assert_eq!(
            chicago.format_in_text(&[(&first, 1)]),
            "(Vaswani and Shazeer 2017)"
        );

        let gb = CitationStyle::builtin(CitationFormat::GbT7714);
        assert!(gb.is_numeric());
        assert_eq!(gb.format_in_text(&[(&first, 1)]), "[1]");
        // 同一文献在文档中复用同一个编号
        assert_eq!(
            gb.format_in_text(&[(&first, 1), (&second, 2), (&first, 1)]),
            "[1,2]"
        );
        assert_eq!(
            gb.format_in_text(&[(&first, 1), (&second, 1), (&first, 3)]),
            "[1,3]"
        );
        assert!(!apa.is_numeric());
    }

    #[test]
    fn compresses_consecutive_numbers() {
        assert_eq!(compress_numbers(&[3]), "3");
        assert_eq!(compress_numbers(&[3, 1]), "1,3");
        assert_eq!(compress_numbers(&[1, 2, 3, 7]), "1-3,7");
        assert_eq!(compress_numbers(&[2, 2, 4, 5]), "2,4,5");
    }

    #[test]
    fn custom_in_text_template_controls_numbering() {
        let item = sample_item();
        let numeric = CitationStyle::custom(CustomCitationStyle {
            key: "ieee".to_string(),
            label: "IEEE".to_string(),
            file_extension: "txt".to_string(),
            file_label: "纯文本引文".to_string(),
            template: "[{index}] {authors}".to_string(),
            in_text_template: "[{index}]".to_string(),
        });
        assert!(numeric.is_numeric());
        assert_eq!(numeric.format_in_text(&[(&item, 4)]), "[4]");

        let author_year = CitationStyle::custom(CustomCitationStyle {
            key: "custom".to_string(),
            label: "自定义".to_string(),
            file_extension: "txt".to_string(),
            file_label: "纯文本引文".to_string(),
            template: "{authors}. {title}.".to_string(),
            in_text_template: "({first_author}, {year})".to_string(),
        });
        assert!(!author_year.is_numeric());
        assert_eq!(
            author_year.format_in_text(&[(&item, 1)]),
            "(Vaswani, 2017)"
        );

        let fallback = CitationStyle::custom(CustomCitationStyle {
            key: "plain".to_string(),
            label: "无文内模板".to_string(),
            file_extension: "txt".to_string(),
            file_label: "纯文本引文".to_string(),
            template: "{title}".to_string(),
            in_text_template: String::new(),
        });
        assert_eq!(fallback.format_in_text(&[(&item, 1)]), "(Vaswani, 2017)");
    }

    #[test]
    fn renders_numbered_bibliography_with_explicit_numbers() {
        let first = sample_item();
        let mut second = sample_item();
        second.title = "BERT".to_string();

        let gb = CitationStyle::builtin(CitationFormat::GbT7714);
        let text = gb.format_numbered_items(&[(&second, 2), (&first, 1)]);
        let entries: Vec<&str> = text.split("\n\n").collect();
        assert_eq!(entries.len(), 2);
        assert!(entries[0].starts_with("[2] "));
        assert!(entries[1].starts_with("[1] "));

        let apa = CitationStyle::builtin(CitationFormat::Apa);
        assert!(!apa.format_numbered_items(&[(&first, 1)]).starts_with('['));
    }

    #[test]
    fn sorts_bibliography_by_author_year_title() {
        let mut first = sample_item();
        first.year = Some(2019);
        let mut second = sample_item();
        second.title = "BERT".to_string();
        second.year = Some(2017);
        let mut third = sample_item();
        third.authors = vec![Author {
            first: "Jacob".to_string(),
            last: "Devlin".to_string(),
            orcid: None,
        }];

        let mut items = vec![&first, &second, &third];
        sort_items_for_bibliography(&mut items);
        assert_eq!(items[0].id, third.id);
        assert_eq!(items[1].id, second.id);
        assert_eq!(items[2].id, first.id);
    }

    #[test]
    fn numbers_multiple_references() {
        let first = sample_item();
        let mut second = sample_item();
        second.title = "BERT".to_string();
        let items = vec![&first, &second];
        let gb = format_items(&items, CitationFormat::GbT7714);
        assert!(gb.starts_with("[1] "));
        assert!(gb.contains("\n\n[2] "));
    }

    #[test]
    fn renders_custom_template_placeholders() {
        let item = sample_item();
        let text = format_template_items(
            &[&item],
            "[{index}] {authors_last_first}. \"{title}\", {venue}, {year}, \
             {volume}({issue}): {pages}. DOI: {doi}",
        );
        assert_eq!(
            text,
            "[1] Vaswani, Ashish; Shazeer, Noam. \"Attention Is All You Need\", \
             NeurIPS, 2017, 30(2): 5998-6008. DOI: 10.5555/attention"
        );
    }

    #[test]
    fn custom_template_drops_empty_field_punctuation() {
        let item = Item::new("Only Title", ItemType::JournalArticle);
        let text = format_template_items(
            &[&item],
            "{authors}. {title}. {venue}, {volume}({issue}): {pages}. {year}",
        );
        assert!(!text.contains("()"));
        assert!(!text.contains(", ,"));
        assert!(!text.contains(", :"));
        assert!(text.contains("Only Title"));
    }

    #[test]
    fn loads_custom_styles_and_skips_invalid_keys() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("citation_styles.json");
        fs::write(
            &path,
            r#"{
  "styles": [
    {
      "key": "IEEE",
      "label": "IEEE",
      "file_extension": ".txt",
      "template": "[{index}] {authors}. {title}. {venue}."
    },
    {
      "key": "apa",
      "label": "冲突的内置键",
      "template": "{title}"
    },
    {
      "key": "ieee",
      "label": "重复键",
      "template": "{title}"
    },
    {
      "key": "empty",
      "label": "缺少模板",
      "template": "   "
    }
  ]
}"#,
        )
        .unwrap();

        let styles = load_custom_styles(&path).unwrap();
        assert_eq!(styles.len(), 1);
        assert_eq!(styles[0].key, "ieee");
        assert_eq!(styles[0].file_extension, "txt");
    }
}
