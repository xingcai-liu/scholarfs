pub mod bibtex;
pub mod remote;
pub mod ris;
pub mod zotero;

use crate::models::{Author, Item, ItemType, Publication};
use crate::store::LibraryStore;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use unicode_normalization::UnicodeNormalization;

/// 导入引擎的统一中间结构：RIS / BibTeX / Zotero / DOI 抓取都先转成它
#[derive(Debug, Clone, Default)]
pub struct ImportCandidate {
    pub item_type: ItemType,
    pub title: String,
    pub authors: Vec<Author>,
    pub year: Option<i32>,
    pub venue: String,
    /// 卷、期、页码、出版社等出版信息
    pub publication: Publication,
    pub identifiers: HashMap<String, String>,
    pub abstract_text: String,
    pub keywords: Vec<String>,
    pub notes: String,
    pub citekey: String,
    /// 待归档到 storage/<item_id>/ 的本地文件；link=true 时只记录路径不复制
    pub attachments: Vec<CandidateAttachment>,
    /// 来源描述（ris 文件名 / zotero 条目 key / DOI），便于报错定位
    pub source: String,
}

#[derive(Debug, Clone)]
pub struct CandidateAttachment {
    pub path: PathBuf,
    pub role: String,
    pub mime_type: String,
    /// true：以外部链接方式挂载（批量迁移大附件时避免复制数 GB 文件）
    pub link: bool,
}

impl ImportCandidate {
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            ..Default::default()
        }
    }
}

/// 一次导入的结果统计
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportReport {
    pub imported: usize,
    pub updated: usize,
    pub skipped: usize,
    pub failed: usize,
    pub item_ids: Vec<String>,
    /// 来源标识 -> 条目 ID，迁移 Zotero 分组时用于建立成员关系
    pub item_ids_by_source: HashMap<String, String>,
    pub errors: Vec<String>,
    /// 因批量导入而延后/跳过的 PDF 全文抽取数量
    pub pdf_extraction_skipped: usize,
}

impl ImportReport {
    pub fn summary(&self) -> String {
        let mut parts = vec![format!("新增 {} 条", self.imported)];
        if self.updated > 0 {
            parts.push(format!("合并 {} 条", self.updated));
        }
        if self.skipped > 0 {
            parts.push(format!("跳过 {} 条", self.skipped));
        }
        if self.failed > 0 {
            parts.push(format!("失败 {} 条", self.failed));
        }
        parts.join("，")
    }
}

/// 按扩展名解析单个文献文件
pub fn parse_file(path: &Path) -> anyhow::Result<Vec<ImportCandidate>> {
    let ext = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let content = fs::read_to_string(path)?;
    let content = content.trim_start_matches('\u{feff}');
    let mut candidates = match ext.as_str() {
        "ris" => ris::parse_ris(content),
        "bib" | "bibtex" => bibtex::parse_bibtex(content),
        other => anyhow::bail!("不支持的导入格式: .{other}（支持 .ris / .bib）"),
    };
    let source = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("文献文件")
        .to_string();
    for candidate in &mut candidates {
        if candidate.source.is_empty() {
            candidate.source = source.clone();
        }
    }
    Ok(candidates)
}

/// 查重后批量落盘：相同 DOI / arXiv / PMID / ISBN / 标题+年份 的候选合并进已有条目
pub fn commit_candidates(
    store: &mut LibraryStore,
    candidates: Vec<ImportCandidate>,
) -> ImportReport {
    let mut index = DedupIndex::build(store);

    let mut report = ImportReport::default();
    let mut seen_ids = HashSet::new();
    for candidate in candidates {
        if candidate.title.trim().is_empty() {
            report.skipped += 1;
            continue;
        }
        let source = candidate.source.clone();
        match commit_one(store, &mut index, candidate) {
            Ok((item_id, created)) => {
                if !source.is_empty() {
                    report
                        .item_ids_by_source
                        .insert(source, item_id.clone());
                }
                if created {
                    report.imported += 1;
                } else {
                    report.updated += 1;
                }
                if seen_ids.insert(item_id.clone()) {
                    report.item_ids.push(item_id);
                }
            }
            Err(err) => {
                report.failed += 1;
                if report.errors.len() < 5 {
                    report.errors.push(err.to_string());
                }
            }
        }
    }
    // 批量导入时逐条累积标签变更，结束前合并成一次索引事务
    store.flush_tag_index();
    report
}

fn commit_one(
    store: &mut LibraryStore,
    index: &mut DedupIndex,
    candidate: ImportCandidate,
) -> anyhow::Result<(String, bool)> {
    let existing_id = index.find(store, &candidate);

    let (item_id, created) = if let Some(item_id) = existing_id {
        let mut item = store
            .items
            .get(&item_id)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("查重命中的条目已不存在: {item_id}"))?;
        // 字段完全一致时不重复写盘，重复导入数千条时可以显著减少 IO
        if merge_candidate(&mut item, &candidate) {
            store.upsert_item(item)?;
        }
        (item_id, false)
    } else {
        let item = item_from_candidate(store, &candidate);
        let item_id = item.id.clone();
        store.upsert_item(item)?;
        (item_id, true)
    };

    if let Some(item) = store.items.get(&item_id) {
        index.insert_item(item);
    }

    attach_files(store, &item_id, &candidate)?;
    Ok((item_id, created))
}

fn item_from_candidate(store: &LibraryStore, candidate: &ImportCandidate) -> Item {
    let mut item = Item::new(candidate.title.trim(), candidate.item_type.clone());
    item.authors = candidate.authors.clone();
    item.year = candidate.year;
    item.venue = candidate.venue.trim().to_string();
    item.publication = candidate.publication.clone();
    item.abstract_text = candidate.abstract_text.trim().to_string();
    item.keywords = dedup_strings(&candidate.keywords);
    item.notes = candidate.notes.trim().to_string();
    item.identifiers = candidate.identifiers.clone();
    item.citekey = if candidate.citekey.trim().is_empty() {
        unique_citekey(store, candidate)
    } else {
        candidate.citekey.trim().to_string()
    };
    item
}

/// 外部调用（如按 DOI 刷新）复用同一套「只补空字段」的合并逻辑
pub fn merge_candidate_into_item(item: &mut Item, candidate: &ImportCandidate) -> bool {
    merge_candidate(item, candidate)
}

/// 把候选字段补进已有条目；返回是否发生了变化
fn merge_candidate(item: &mut Item, candidate: &ImportCandidate) -> bool {
    let mut changed = false;
    if item.title.trim().is_empty() && !candidate.title.trim().is_empty() {
        item.title = candidate.title.trim().to_string();
        changed = true;
    }
    if item.authors.is_empty() && !candidate.authors.is_empty() {
        item.authors = candidate.authors.clone();
        changed = true;
    }
    if item.year.is_none() && candidate.year.is_some() {
        item.year = candidate.year;
        changed = true;
    }
    if item.venue.trim().is_empty() && !candidate.venue.trim().is_empty() {
        item.venue = candidate.venue.trim().to_string();
        changed = true;
    }
    let before_publication = item.publication.clone();
    merge_publication(&mut item.publication, &candidate.publication);
    if item.publication != before_publication {
        changed = true;
    }
    if item.abstract_text.trim().is_empty() && !candidate.abstract_text.trim().is_empty() {
        item.abstract_text = candidate.abstract_text.trim().to_string();
        changed = true;
    }
    for (key, value) in &candidate.identifiers {
        if value.trim().is_empty() {
            continue;
        }
        if !item.identifiers.contains_key(key) {
            item.identifiers.insert(key.clone(), value.clone());
            changed = true;
        }
    }
    let before_keywords = item.keywords.clone();
    let mut keywords = item.keywords.clone();
    keywords.extend(candidate.keywords.iter().cloned());
    item.keywords = dedup_strings(&keywords);
    if item.keywords != before_keywords {
        changed = true;
    }
    if !candidate.notes.trim().is_empty() {
        let notes = candidate.notes.trim();
        if item.notes.trim().is_empty() {
            item.notes = notes.to_string();
            changed = true;
        } else if !item.notes.contains(notes) {
            item.notes.push_str("\n\n");
            item.notes.push_str(notes);
            changed = true;
        }
    }
    if item.citekey.trim().is_empty() && !candidate.citekey.trim().is_empty() {
        item.citekey = candidate.citekey.trim().to_string();
        changed = true;
    }
    changed
}

/// 出版字段按「空字段才补齐」合并，未建模的扩展字段同样保留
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
        if value.trim().is_empty() {
            continue;
        }
        target
            .extra
            .entry(key.clone())
            .or_insert_with(|| value.trim().to_string());
    }
}

/// 把候选附带的本地文件绑定到条目：默认复制到 storage/<item_id>/，
/// `link=true` 的附件（如 Zotero 批量迁移）只记录原始路径，避免复制数 GB 文件。
fn attach_files(
    store: &mut LibraryStore,
    item_id: &str,
    candidate: &ImportCandidate,
) -> anyhow::Result<()> {
    for attachment in &candidate.attachments {
        if !attachment.path.is_file() {
            continue;
        }
        let filename = attachment
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("attachment.bin");
        let exists = store
            .items
            .get(item_id)
            .is_some_and(|item| item.attachments.iter().any(|a| a.filename == filename));
        if exists {
            continue;
        }
        let mime = if attachment.mime_type.is_empty() {
            guess_mime(&attachment.path)
        } else {
            attachment.mime_type.clone()
        };
        if attachment.link {
            store.attach_linked_file(item_id, &attachment.path, &attachment.role, &mime)?;
        } else {
            store.attach_managed_file(item_id, &attachment.path, &attachment.role, &mime)?;
        }
    }
    Ok(())
}

/// O(1) 强标识符索引 + 规范化标题索引
#[derive(Default)]
struct DedupIndex {
    strong: HashMap<String, String>,
    titles: HashMap<String, Vec<String>>,
}

impl DedupIndex {
    fn build(store: &LibraryStore) -> Self {
        let mut index = Self::default();
        for item in store.items.values() {
            index.insert_item(item);
        }
        index
    }

    fn insert_item(&mut self, item: &Item) {
        for key in identifier_keys(&item.identifiers) {
            self.strong.entry(key).or_insert_with(|| item.id.clone());
        }
        let title = normalize_title(&item.title);
        if !title.is_empty() {
            let ids = self.titles.entry(title).or_default();
            if !ids.contains(&item.id) {
                ids.push(item.id.clone());
            }
        }
    }

    fn find(&self, store: &LibraryStore, candidate: &ImportCandidate) -> Option<String> {
        for key in identifier_keys(&candidate.identifiers) {
            if let Some(item_id) = self.strong.get(&key) {
                return Some(item_id.clone());
            }
        }
        let title = normalize_title(&candidate.title);
        if !title.is_empty()
            && let Some(ids) = self.titles.get(&title)
        {
            for item_id in ids {
                if let Some(item) = store.items.get(item_id)
                    && years_compatible(item.year, candidate.year)
                {
                    return Some(item_id.clone());
                }
            }
        }
        None
    }
}

/// 强标识符规范化：DOI 去前缀、arXiv 去版本号、ISBN 去连字符
fn identifier_keys(identifiers: &HashMap<String, String>) -> Vec<String> {
    let mut keys = Vec::new();
    if let Some(doi) = identifiers.get("doi").map(|doi| normalize_doi(doi))
        && !doi.is_empty()
    {
        keys.push(format!("doi:{doi}"));
    }
    if let Some(arxiv) = identifiers
        .get("arxiv")
        .map(|id| normalize_arxiv_id(id))
        .filter(|id| !id.is_empty())
    {
        keys.push(format!("arxiv:{arxiv}"));
    }
    for (name, prefix) in [("pmid", "pmid"), ("pmcid", "pmcid")] {
        if let Some(value) = identifiers.get(name) {
            let value = value.trim().to_lowercase();
            if !value.is_empty() {
                keys.push(format!("{prefix}:{value}"));
            }
        }
    }
    if let Some(isbn) = identifiers.get("isbn").map(|isbn| normalize_isbn(isbn))
        && !isbn.is_empty()
    {
        keys.push(format!("isbn:{isbn}"));
    }
    keys
}

fn normalize_isbn(value: &str) -> String {
    value
        .chars()
        .filter(|c| c.is_ascii_digit() || c.eq_ignore_ascii_case(&'x'))
        .collect::<String>()
        .to_lowercase()
}

/// 年份相同或相差不超过 1 年视为同一作品（兼容 arXiv 跨年转正刊）；
/// 任一侧缺年份时无法排除重复，按重复处理以避免产生副本。
fn years_compatible(left: Option<i32>, right: Option<i32>) -> bool {
    match (left, right) {
        (Some(left), Some(right)) => left.abs_diff(right) <= 1,
        _ => true,
    }
}

fn unique_citekey(store: &LibraryStore, candidate: &ImportCandidate) -> String {
    let last = candidate
        .authors
        .first()
        .map(|author| author.last.as_str())
        .unwrap_or("anon");
    let year = candidate
        .year
        .map(|year| year.to_string())
        .unwrap_or_else(|| "nd".to_string());
    let word = candidate
        .title
        .split_whitespace()
        .find(|word| word.chars().any(|c| c.is_alphanumeric()))
        .unwrap_or("item");
    let raw = format!("{last}{year}{word}");
    let base: String = raw
        .chars()
        .filter(|c| c.is_alphanumeric())
        .take(32)
        .collect();
    let base = if base.is_empty() {
        format!("item{}", year)
    } else {
        base
    };

    let mut candidate_key = base.clone();
    let mut suffix = 2;
    while store
        .items
        .values()
        .any(|item| item.citekey.eq_ignore_ascii_case(&candidate_key))
    {
        candidate_key = format!("{base}{suffix}");
        suffix += 1;
    }
    candidate_key
}

pub(crate) fn dedup_strings(values: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for value in values {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            continue;
        }
        if seen.insert(trimmed.to_lowercase()) {
            result.push(trimmed.to_string());
        }
    }
    result
}

pub(crate) fn normalize_doi(value: &str) -> String {
    let mut doi = value.trim().to_lowercase();
    for prefix in [
        "https://doi.org/",
        "http://doi.org/",
        "https://dx.doi.org/",
        "http://dx.doi.org/",
        "doi:",
    ] {
        if let Some(rest) = doi.strip_prefix(prefix) {
            doi = rest.trim().to_string();
            break;
        }
    }
    // 百分号编码形式（如 %3C）与 Crossref 返回的原始字符统一，避免后续 URL 二次编码
    decode_percent_encoded(&doi)
}

/// 解码字符串中的百分号转义；遇到非法 UTF-8 时保留原值
fn decode_percent_encoded(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let high = (bytes[index + 1] as char).to_digit(16);
            let low = (bytes[index + 2] as char).to_digit(16);
            if let (Some(high), Some(low)) = (high, low) {
                decoded.push((high * 16 + low) as u8);
                index += 3;
                continue;
            }
        }
        decoded.push(bytes[index]);
        index += 1;
    }
    String::from_utf8(decoded).unwrap_or_else(|_| value.to_string())
}

/// 从 DOI / arXiv 链接 / "arXiv:2401.12345v2" 等文本中提取 DOI
pub(crate) fn extract_doi(value: &str) -> Option<String> {
    let text = value.trim();
    // 分号可以是 DOI 后缀的一部分（如 ...CO;2），不能作为分隔符
    for token in text.split_whitespace() {
        let candidate = token
            .trim()
            .trim_end_matches(',')
            .trim_start_matches("doi:")
            .trim_start_matches("https://doi.org/")
            .trim_start_matches("http://doi.org/")
            .trim_start_matches("https://dx.doi.org/")
            .trim_start_matches("http://dx.doi.org/");
        if candidate.starts_with("10.") && candidate.contains('/') {
            return Some(normalize_doi(candidate));
        }
    }
    None
}

pub(crate) fn normalize_arxiv_id(value: &str) -> String {
    let id = value
        .trim()
        .to_lowercase()
        .trim_start_matches("arxiv:")
        .trim_start_matches("https://arxiv.org/abs/")
        .trim_start_matches("http://arxiv.org/abs/")
        .trim_start_matches("arxiv.org/abs/")
        .to_string();
    strip_arxiv_version(&id)
}

fn strip_arxiv_version(id: &str) -> String {
    let trimmed = id.trim_end_matches('/');
    if let Some(position) = trimmed.rfind('v')
        && trimmed[position + 1..].chars().all(|c| c.is_ascii_digit())
        && position + 1 < trimmed.len()
    {
        return trimmed[..position].to_string();
    }
    trimmed.to_string()
}

pub(crate) fn extract_arxiv_id(value: &str) -> Option<String> {
    let text = value.to_lowercase().replace("arxiv:", " ");
    for token in text.split(|c: char| {
        c.is_whitespace() || c == ',' || c == ';' || c == '(' || c == ')' || c == '<' || c == '>'
    }) {
        let token = token
            .trim()
            .trim_start_matches("https://arxiv.org/abs/")
            .trim_start_matches("http://arxiv.org/abs/")
            .trim_end_matches(".pdf")
            .trim_end_matches('/');
        if token.is_empty() {
            continue;
        }
        let stripped = strip_arxiv_version(token);
        // 新式编号 2401.12345 或旧式 hep-th/9901001
        let modern = stripped.split_once('.').is_some_and(|(left, right)| {
            left.len() == 4
                && left.chars().all(|c| c.is_ascii_digit())
                && (4..=5).contains(&right.len())
                && right.chars().all(|c| c.is_ascii_digit())
        });
        let legacy = stripped.split_once('/').is_some_and(|(left, right)| {
            left.chars().any(|c| c.is_ascii_alphabetic())
                && left.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                && right.len() == 7
                && right.chars().all(|c| c.is_ascii_digit())
        });
        if modern || legacy {
            return Some(stripped);
        }
    }
    None
}

pub(crate) fn normalize_title(value: &str) -> String {
    value
        .nfkc()
        .collect::<String>()
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect()
}

/// 解析 "Last, First" / "First Last" 形式的作者名
pub(crate) fn parse_author_name(value: &str) -> Option<Author> {
    let value = normalize_whitespace(&strip_braces(value));
    if value.is_empty() || value.eq_ignore_ascii_case("others") {
        return None;
    }
    if let Some((last, first)) = value.split_once(',') {
        let last = last.trim();
        let first = first.trim();
        if last.is_empty() && first.is_empty() {
            return None;
        }
        return Some(Author {
            first: first.to_string(),
            last: last.to_string(),
            orcid: None,
        });
    }
    let mut parts: Vec<&str> = value.split_whitespace().collect();
    let last = parts.pop().unwrap_or_default().to_string();
    Some(Author {
        first: parts.join(" "),
        last,
        orcid: None,
    })
}

/// 从 "2021-05-01" / "2021" / "May 2021" 中提取四位年份
pub(crate) fn parse_year(value: &str) -> Option<i32> {
    value
        .split(|c: char| !c.is_ascii_digit())
        .filter(|part| part.len() == 4)
        .find_map(|part| part.parse::<i32>().ok())
        .filter(|year| (1000..=3000).contains(year))
}

pub(crate) fn strip_braces(value: &str) -> String {
    value
        .chars()
        .filter(|c| *c != '{' && *c != '}')
        .collect::<String>()
        .replace("\\&", "&")
        .replace("~", " ")
}

pub(crate) fn normalize_whitespace(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(crate) fn guess_mime(path: &Path) -> String {
    match path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "pdf" => "application/pdf".to_string(),
        "html" | "htm" => "text/html".to_string(),
        "txt" | "md" => "text/plain".to_string(),
        "csv" => "text/csv".to_string(),
        "json" => "application/json".to_string(),
        _ => "application/octet-stream".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::LibraryPaths;

    fn candidate(title: &str, doi: Option<&str>) -> ImportCandidate {
        let mut candidate = ImportCandidate::new(title);
        candidate.year = Some(2024);
        candidate
            .authors
            .push(parse_author_name("Vaswani, Ashish").unwrap());
        if let Some(doi) = doi {
            candidate
                .identifiers
                .insert("doi".to_string(), doi.to_string());
        }
        candidate
    }

    #[test]
    fn commit_dedups_by_doi_and_merges_fields() {
        let dir = tempfile::tempdir().unwrap();
        let (_, _) = LibraryPaths::ensure_initialized(dir.path()).unwrap();
        let mut store = LibraryStore::open(dir.path()).unwrap();

        let report = commit_candidates(
            &mut store,
            vec![candidate("Attention Is All You Need", Some("10.1000/ABC"))],
        );
        assert_eq!(report.imported, 1);
        assert_eq!(store.items.len(), 1);

        let mut duplicate = candidate("Attention Is All You Need", Some("10.1000/abc"));
        duplicate.abstract_text = "补充摘要".to_string();
        duplicate.keywords.push("transformer".to_string());
        let report = commit_candidates(&mut store, vec![duplicate]);
        assert_eq!(report.updated, 1);
        assert_eq!(report.imported, 0);
        assert_eq!(store.items.len(), 1);
        let item = store.items.values().next().unwrap();
        assert_eq!(item.abstract_text, "补充摘要");
        assert_eq!(item.keywords, vec!["transformer".to_string()]);
    }

    #[test]
    fn commit_skips_empty_and_attaches_file() {
        let dir = tempfile::tempdir().unwrap();
        let (_, _) = LibraryPaths::ensure_initialized(dir.path()).unwrap();
        let mut store = LibraryStore::open(dir.path()).unwrap();

        let mut empty = ImportCandidate::new("   ");
        empty.year = Some(2020);
        let report = commit_candidates(&mut store, vec![empty]);
        assert_eq!(report.skipped, 1);

        let pdf = dir.path().join("paper.pdf");
        fs::write(&pdf, b"%PDF-1.4").unwrap();
        let mut candidate = candidate("A Paper With File", None);
        candidate.attachments.push(CandidateAttachment {
            path: pdf,
            role: "primary_pdf".to_string(),
            mime_type: "application/pdf".to_string(),
            link: false,
        });
        let report = commit_candidates(&mut store, vec![candidate]);
        assert_eq!(report.imported, 1);
        let item = store.items.values().next().unwrap();
        assert_eq!(item.attachments.len(), 1);
        assert!(
            store
                .resolve_attachment_path(&item.attachments[0])
                .is_file()
        );
    }

    #[test]
    fn dedups_by_title_when_year_is_missing_and_merges_publication() {
        let dir = tempfile::tempdir().unwrap();
        let (_, _) = LibraryPaths::ensure_initialized(dir.path()).unwrap();
        let mut store = LibraryStore::open(dir.path()).unwrap();

        let mut first = candidate("Climate Change and Water", None);
        first.year = None;
        let report = commit_candidates(&mut store, vec![first]);
        assert_eq!(report.imported, 1);

        let mut second = candidate("Climate change and water.", None);
        second.year = Some(2021);
        second.publication.volume = "12".to_string();
        second.publication.issue = "3".to_string();
        second.publication.pages = "45-67".to_string();
        let report = commit_candidates(&mut store, vec![second]);
        assert_eq!(report.updated, 1);
        assert_eq!(report.imported, 0);
        assert_eq!(store.items.len(), 1);
        let item = store.items.values().next().unwrap();
        assert_eq!(item.year, Some(2021));
        assert_eq!(item.publication.volume, "12");
        assert_eq!(item.publication.issue, "3");
        assert_eq!(item.publication.pages, "45-67");
    }

    #[test]
    fn extracts_identifiers_from_text() {
        assert_eq!(
            extract_doi("https://doi.org/10.1038/NATURE12373").as_deref(),
            Some("10.1038/nature12373")
        );
        assert_eq!(
            extract_arxiv_id("arXiv:2401.12345v2").as_deref(),
            Some("2401.12345")
        );
        assert_eq!(
            extract_arxiv_id("https://arxiv.org/abs/hep-th/9901001").as_deref(),
            Some("hep-th/9901001")
        );
        assert_eq!(extract_doi("no identifier here"), None);
        assert_eq!(
            extract_doi("10.1175/1520-0493(1997)125<3279:YLSHMS>2.0.CO;2").as_deref(),
            Some("10.1175/1520-0493(1997)125<3279:ylshms>2.0.co;2")
        );
        assert_eq!(
            extract_doi(
                "https://doi.org/10.1175/1520-0493(1997)125%3C3279:YLSHMS%3E2.0.CO;2"
            )
            .as_deref(),
            Some("10.1175/1520-0493(1997)125<3279:ylshms>2.0.co;2")
        );
    }
}
