use super::{
    ImportCandidate, dedup_strings, extract_arxiv_id, extract_doi, normalize_arxiv_id,
    normalize_doi, parse_author_name, parse_year,
};
use crate::models::{ItemType, Publication};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

const USER_AGENT: &str = concat!("ScholarFS/", env!("CARGO_PKG_VERSION"));
const TIMEOUT: Duration = Duration::from_secs(20);
/// PDF 体积可能较大，下载超时单独放宽
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(120);

/// 根据用户输入的 DOI / arXiv 编号或链接抓取元数据
pub fn fetch_identifier(input: &str) -> anyhow::Result<ImportCandidate> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        anyhow::bail!("请输入 DOI 或 arXiv 编号");
    }
    if let Some(doi) = extract_doi(trimmed) {
        return fetch_doi(&doi);
    }
    if let Some(arxiv) = extract_arxiv_id(trimmed) {
        return fetch_arxiv(&arxiv);
    }
    anyhow::bail!("无法识别的 DOI / arXiv 标识: {trimmed}")
}

pub fn fetch_doi(doi: &str) -> anyhow::Result<ImportCandidate> {
    let doi = normalize_doi(doi);
    let url = crossref_works_url(&doi)?;
    let candidate = parse_crossref_response(&fetch_metadata(url)?)?;
    anyhow::ensure!(
        candidate.identifiers.get("doi") == Some(&doi),
        "Crossref 返回的 DOI 与请求 {doi} 不一致"
    );
    Ok(candidate)
}

/// Crossref 工作接口地址：按路径段编码 DOI，保留括号、冒号、分号等合法字符
fn crossref_works_url(doi: &str) -> anyhow::Result<reqwest::Url> {
    let mut url = reqwest::Url::parse("https://api.crossref.org/works")?;
    url.path_segments_mut()
        .expect("Crossref URL")
        .extend(doi.split('/'));
    Ok(url)
}

pub fn fetch_arxiv(arxiv_id: &str) -> anyhow::Result<ImportCandidate> {
    let arxiv_id = normalize_arxiv_id(arxiv_id);
    let mut url = reqwest::Url::parse("https://export.arxiv.org/api/query")?;
    url.query_pairs_mut().append_pair("id_list", &arxiv_id);
    let candidate = parse_arxiv_response(&fetch_metadata(url)?, &arxiv_id)?;
    anyhow::ensure!(
        candidate.identifiers.get("arxiv") == Some(&arxiv_id),
        "arXiv 返回的编号与请求 {arxiv_id} 不一致"
    );
    Ok(candidate)
}

/// 按 DOI / arXiv 编号依次尝试，把 PDF 下载到 dest_dir
pub fn download_pdf(
    identifier: &str,
    dest_dir: &Path,
    file_stem: &str,
) -> anyhow::Result<PathBuf> {
    let urls = resolve_pdf_urls(identifier)?;
    fs::create_dir_all(dest_dir)?;
    let client = reqwest::blocking::Client::builder()
        .user_agent(USER_AGENT)
        .timeout(DOWNLOAD_TIMEOUT)
        .build()?;
    let mut failures = Vec::new();
    for url in urls {
        match client.get(&url).send() {
            Ok(response) => {
                let status = response.status();
                if !status.is_success() {
                    failures.push(format!("{url} 返回 HTTP {status}"));
                    continue;
                }
                let content_type = response
                    .headers()
                    .get(reqwest::header::CONTENT_TYPE)
                    .and_then(|value| value.to_str().ok())
                    .unwrap_or_default()
                    .to_string();
                let bytes = match response.bytes() {
                    Ok(bytes) => bytes,
                    Err(err) => {
                        failures.push(format!("{url} 读取响应失败：{err}"));
                        continue;
                    }
                };
                if !looks_like_pdf(&content_type, &bytes) {
                    failures.push(format!("{url} 返回的不是 PDF（{content_type}）"));
                    continue;
                }
                let path = dest_dir.join(format!("{}.pdf", sanitize_file_stem(file_stem)));
                fs::write(&path, &bytes)?;
                return Ok(path);
            }
            Err(err) => failures.push(format!("{url} 下载失败：{err}")),
        }
    }
    anyhow::bail!("未能下载 PDF：{}", failures.join("；"))
}

/// 解析可能的 PDF 地址：arXiv 官方地址 → OpenAlex → Semantic Scholar，按顺序尝试
fn resolve_pdf_urls(identifier: &str) -> anyhow::Result<Vec<String>> {
    let trimmed = identifier.trim();
    if trimmed.is_empty() {
        anyhow::bail!("请输入 DOI 或 arXiv 编号");
    }
    let mut urls = Vec::new();
    if let Some(doi) = extract_doi(trimmed) {
        // arXiv 的 DOI（10.48550/arXiv.xxxx）直接走官方 PDF
        if let Some(arxiv) = doi.strip_prefix("10.48550/arxiv.") {
            urls.push(format!("https://arxiv.org/pdf/{arxiv}"));
        }
        urls.extend(openalex_pdf_urls(&doi));
        urls.extend(semantic_scholar_pdf_urls(&doi));
    } else if let Some(arxiv) = extract_arxiv_id(trimmed) {
        urls.push(format!("https://arxiv.org/pdf/{arxiv}"));
    } else {
        anyhow::bail!("无法识别的 DOI / arXiv 标识: {trimmed}");
    }
    let mut seen = HashSet::new();
    let urls: Vec<String> = urls
        .into_iter()
        .filter(|url| url.starts_with("http"))
        .filter(|url| seen.insert(url.clone()))
        .collect();
    if urls.is_empty() {
        anyhow::bail!("未找到 {trimmed} 可下载的 PDF 地址");
    }
    Ok(urls)
}

fn openalex_pdf_urls(doi: &str) -> Vec<String> {
    let Ok(url) = reqwest::Url::parse(&format!(
        "https://api.openalex.org/works/https://doi.org/{doi}"
    )) else {
        return Vec::new();
    };
    let Some(body) = fetch_optional(url) else {
        return Vec::new();
    };
    let Ok(root) = serde_json::from_str::<Value>(&body) else {
        return Vec::new();
    };
    let mut urls = Vec::new();
    if let Some(url) = root
        .pointer("/best_oa_location/pdf_url")
        .and_then(Value::as_str)
    {
        urls.push(url.to_string());
    }
    if let Some(locations) = root.get("locations").and_then(Value::as_array) {
        for location in locations {
            if let Some(url) = location.get("pdf_url").and_then(Value::as_str) {
                urls.push(url.to_string());
            }
        }
    }
    urls
}

fn semantic_scholar_pdf_urls(doi: &str) -> Vec<String> {
    let Ok(url) = reqwest::Url::parse(&format!(
        "https://api.semanticscholar.org/graph/v1/paper/DOI:{doi}?fields=openAccessPdf"
    )) else {
        return Vec::new();
    };
    let Some(body) = fetch_optional(url) else {
        return Vec::new();
    };
    let Ok(root) = serde_json::from_str::<Value>(&body) else {
        return Vec::new();
    };
    root.pointer("/openAccessPdf/url")
        .and_then(Value::as_str)
        .map(|url| vec![url.to_string()])
        .unwrap_or_default()
}

/// 可选来源失败时静默跳过，不重试也不影响主流程
fn fetch_optional(url: reqwest::Url) -> Option<String> {
    let client = http_client().ok()?;
    let response = client.get(url).send().ok()?;
    if !response.status().is_success() {
        return None;
    }
    response.text().ok()
}

fn looks_like_pdf(content_type: &str, bytes: &[u8]) -> bool {
    bytes.starts_with(b"%PDF") || content_type.to_ascii_lowercase().contains("application/pdf")
}

fn sanitize_file_stem(value: &str) -> String {
    let cleaned: String = value
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '-' | '_' | ' ' | '.') {
                c
            } else {
                '_'
            }
        })
        .take(120)
        .collect();
    let trimmed = cleaned.trim().trim_matches('.').trim().to_string();
    if trimmed.is_empty() {
        "paper".to_string()
    } else {
        trimmed
    }
}

fn fetch_metadata(url: reqwest::Url) -> anyhow::Result<String> {
    let client = http_client()?;
    for attempt in 1..=2 {
        let failure = match client.get(url.clone()).send() {
            Ok(response) => {
                let status = response.status();
                let body = response.text()?;
                if status.is_success() {
                    return Ok(body);
                }
                let excerpt: String = body.chars().take(512).collect();
                let error = anyhow::anyhow!("元数据请求 {url} 失败，HTTP {status}，响应 {excerpt}");
                if !status.is_server_error() && status.as_u16() != 429 {
                    return Err(error);
                }
                error
            }
            Err(err) => anyhow::Error::new(err).context(format!("元数据请求失败，URL {url}")),
        };
        if attempt == 2 {
            return Err(failure);
        }
        eprintln!("元数据请求将重试 attempt={attempt} error={failure:#}");
        std::thread::sleep(Duration::from_secs(3));
    }
    unreachable!()
}

fn http_client() -> anyhow::Result<reqwest::blocking::Client> {
    Ok(reqwest::blocking::Client::builder()
        .user_agent(USER_AGENT)
        .timeout(TIMEOUT)
        .build()?)
}

pub fn parse_crossref_response(body: &str) -> anyhow::Result<ImportCandidate> {
    let root: Value = serde_json::from_str(body)?;
    let message = root
        .get("message")
        .ok_or_else(|| anyhow::anyhow!("Crossref 响应缺少 message 字段"))?;

    let title = json_first_string(message, "title").unwrap_or_default();
    if title.is_empty() {
        anyhow::bail!("Crossref 未返回标题");
    }

    let mut authors = Vec::new();
    if let Some(items) = message.get("author").and_then(Value::as_array) {
        for author in items {
            let family = author.get("family").and_then(Value::as_str).unwrap_or("");
            let given = author.get("given").and_then(Value::as_str).unwrap_or("");
            if !family.is_empty() {
                authors.push(crate::models::Author {
                    first: given.trim().to_string(),
                    last: family.trim().to_string(),
                    orcid: author
                        .get("ORCID")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                });
            } else if let Some(name) = author.get("name").and_then(Value::as_str)
                && let Some(parsed) = parse_author_name(name)
            {
                authors.push(parsed);
            }
        }
    }

    let year = message
        .get("issued")
        .or_else(|| message.get("published-print"))
        .or_else(|| message.get("published-online"))
        .and_then(|issued| issued.get("date-parts"))
        .and_then(Value::as_array)
        .and_then(|parts| parts.first())
        .and_then(Value::as_array)
        .and_then(|parts| parts.first())
        .and_then(Value::as_i64)
        .and_then(|year| i32::try_from(year).ok());

    let mut identifiers = HashMap::new();
    if let Some(doi) = message.get("DOI").and_then(Value::as_str) {
        identifiers.insert("doi".to_string(), normalize_doi(doi));
    }
    if let Some(url) = message.get("URL").and_then(Value::as_str) {
        identifiers.insert("url".to_string(), url.to_string());
    }

    let keywords = message
        .get("subject")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    let abstract_text = message
        .get("abstract")
        .and_then(Value::as_str)
        .map(strip_markup)
        .unwrap_or_default();

    let container = json_first_string(message, "container-title").unwrap_or_default();

    let publication = Publication {
        volume: message
            .get("volume")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        issue: message
            .get("issue")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        pages: message
            .get("page")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        publisher: message
            .get("publisher")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        issn: json_first_string(message, "ISSN").unwrap_or_default(),
        isbn: json_first_string(message, "ISBN").unwrap_or_default(),
        language: message
            .get("language")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        short_title: json_first_string(message, "short-container-title").unwrap_or_default(),
        journal_abbreviation: json_first_string(message, "short-container-title")
            .unwrap_or_default(),
        ..Default::default()
    };
    if !publication.isbn.is_empty() {
        identifiers.insert("isbn".to_string(), publication.isbn.clone());
    }

    Ok(ImportCandidate {
        item_type: crossref_item_type(
            message
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or_default(),
        ),
        title: strip_markup(&title),
        authors,
        year,
        venue: container,
        publication,
        identifiers,
        abstract_text,
        keywords: dedup_strings(&keywords),
        notes: String::new(),
        citekey: String::new(),
        attachments: Vec::new(),
        source: "crossref".to_string(),
    })
}

pub fn parse_arxiv_response(body: &str, arxiv_id: &str) -> anyhow::Result<ImportCandidate> {
    let entry = body
        .split("<entry>")
        .nth(1)
        .ok_or_else(|| anyhow::anyhow!("arXiv 响应中没有找到 entry（编号可能不存在）"))?;

    let title = tag_text(entry, "title")
        .map(|title| title.split_whitespace().collect::<Vec<_>>().join(" "))
        .unwrap_or_default();
    if title.is_empty() {
        anyhow::bail!("arXiv 未返回标题");
    }
    let abstract_text = tag_text(entry, "summary")
        .map(|summary| summary.split_whitespace().collect::<Vec<_>>().join(" "))
        .unwrap_or_default();

    let authors = entry
        .split("<author>")
        .skip(1)
        .filter_map(|chunk| tag_text(chunk, "name"))
        .filter_map(|name| parse_author_name(&name))
        .collect();

    let year = tag_text(entry, "published").and_then(|date| parse_year(&date));

    let mut identifiers = HashMap::new();
    let id = tag_text(entry, "id")
        .and_then(|id| extract_arxiv_id(&id))
        .ok_or_else(|| anyhow::anyhow!("arXiv 未返回有效论文编号，查询编号 {arxiv_id}"))?;
    identifiers.insert("arxiv".to_string(), id);
    if let Some(doi) = tag_text(entry, "arxiv:doi") {
        identifiers.insert("doi".to_string(), normalize_doi(&doi));
    }

    let venue = tag_text(entry, "arxiv:journal_ref").unwrap_or_default();
    let keywords = entry
        .split("<category")
        .skip(1)
        .filter_map(|chunk| {
            let start = chunk.find("term=\"")? + 6;
            let rest = &chunk[start..];
            let end = rest.find('"')?;
            Some(rest[..end].to_string())
        })
        .collect::<Vec<_>>();

    Ok(ImportCandidate {
        item_type: ItemType::Preprint,
        title,
        authors,
        year,
        venue,
        publication: Publication::default(),
        identifiers,
        abstract_text,
        keywords: dedup_strings(&keywords),
        notes: String::new(),
        citekey: String::new(),
        attachments: Vec::new(),
        source: format!("arxiv:{arxiv_id}"),
    })
}

fn json_first_string(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_array)
        .and_then(|items| items.first())
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn crossref_item_type(type_name: &str) -> ItemType {
    match type_name {
        "journal-article" | "article" => ItemType::JournalArticle,
        "proceedings-article" | "conference-paper" => ItemType::ConferencePaper,
        "posted-content" | "preprint" => ItemType::Preprint,
        "book" | "book-chapter" | "edited-book" | "monograph" => ItemType::Book,
        "report" | "standard" => ItemType::Report,
        "dataset" => ItemType::Dataset,
        "software" => ItemType::Software,
        _ => ItemType::Other,
    }
}

/// 去掉 Crossref 摘要里的 JATS / HTML 标签并解码常见实体
pub fn strip_markup(value: &str) -> String {
    let mut result = String::with_capacity(value.len());
    let mut in_tag = false;
    for c in value.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => result.push(c),
            _ => {}
        }
    }
    decode_entities(&result)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn tag_text(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}");
    let start = xml.find(&open)?;
    let start = xml[start..].find('>')? + start + 1;
    let close = format!("</{tag}>");
    let end = xml[start..].find(&close)? + start;
    Some(decode_entities(xml[start..end].trim()))
}

fn decode_entities(value: &str) -> String {
    value
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
}

#[cfg(test)]
mod tests {
    use super::*;

    const CROSSREF: &str = r#"{
      "message": {
        "title": ["Attention Is All You Need"],
        "author": [
          {"given": "Ashish", "family": "Vaswani"},
          {"given": "Noam", "family": "Shazeer"}
        ],
        "issued": {"date-parts": [[2017, 6, 12]]},
        "container-title": ["Advances in Neural Information Processing Systems"],
        "volume": "30",
        "issue": "2",
        "page": "5998-6008",
        "publisher": "Curran Associates",
        "ISSN": ["1049-5258"],
        "DOI": "10.48550/arXiv.1706.03762",
        "URL": "https://doi.org/10.48550/arxiv.1706.03762",
        "abstract": "<jats:p>The dominant sequence transduction models.</jats:p>",
        "subject": ["Artificial Intelligence", "deep learning"],
        "type": "posted-content"
      }
    }"#;

    const ARXIV: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<feed xmlns="http://www.w3.org/2005/Atom">
  <title>ArXiv Query</title>
  <entry>
    <id>http://arxiv.org/abs/1706.03762v5</id>
    <published>2017-06-12T17:57:34Z</published>
    <title>Attention Is All You Need</title>
    <summary>  The dominant sequence transduction models.</summary>
    <author><name>Ashish Vaswani</name></author>
    <author><name>Noam Shazeer</name></author>
    <arxiv:doi>10.48550/arXiv.1706.03762</arxiv:doi>
    <arxiv:journal_ref>NeurIPS 2017</arxiv:journal_ref>
    <category term="cs.CL" scheme="http://arxiv.org/schemas/atom"/>
  </entry>
</feed>"#;

    #[test]
    fn builds_crossref_url_for_special_doi_characters() {
        let doi = "10.1175/1520-0493(1997)125<3279:ylshms>2.0.co;2";
        let url = crossref_works_url(doi).unwrap();
        assert_eq!(
            url.as_str(),
            "https://api.crossref.org/works/10.1175/1520-0493(1997)125%3C3279:ylshms%3E2.0.co;2"
        );
    }

    #[test]
    fn parses_crossref_response() {
        let candidate = parse_crossref_response(CROSSREF).unwrap();
        assert_eq!(candidate.title, "Attention Is All You Need");
        assert_eq!(candidate.year, Some(2017));
        assert_eq!(candidate.item_type, ItemType::Preprint);
        assert_eq!(candidate.authors.len(), 2);
        assert_eq!(candidate.authors[0].last, "Vaswani");
        assert_eq!(
            candidate.abstract_text,
            "The dominant sequence transduction models."
        );
        assert_eq!(candidate.keywords.len(), 2);
        assert_eq!(candidate.publication.volume, "30");
        assert_eq!(candidate.publication.issue, "2");
        assert_eq!(candidate.publication.pages, "5998-6008");
    }

    #[test]
    fn parses_arxiv_response() {
        let candidate = parse_arxiv_response(ARXIV, "1706.03762v5").unwrap();
        assert_eq!(candidate.title, "Attention Is All You Need");
        assert_eq!(candidate.year, Some(2017));
        assert_eq!(candidate.authors.len(), 2);
        assert_eq!(
            candidate.identifiers.get("arxiv").map(String::as_str),
            Some("1706.03762")
        );
        assert_eq!(candidate.venue, "NeurIPS 2017");
        assert_eq!(candidate.keywords, vec!["cs.CL"]);
    }

    #[test]
    fn strips_markup() {
        assert_eq!(
            strip_markup("<p>Hello &amp; <b>world</b></p>"),
            "Hello & world"
        );
    }

    #[test]
    fn sanitizes_pdf_file_stem() {
        assert_eq!(
            sanitize_file_stem("Vaswani - 2017 - Attention: Is/All?"),
            "Vaswani - 2017 - Attention_ Is_All_"
        );
        assert_eq!(sanitize_file_stem("   "), "paper");
        assert_eq!(sanitize_file_stem("深度学习 综述"), "深度学习 综述");
    }

    #[test]
    fn detects_pdf_payload() {
        assert!(looks_like_pdf("application/octet-stream", b"%PDF-1.7"));
        assert!(looks_like_pdf("application/pdf; charset=binary", b""));
        assert!(!looks_like_pdf("text/html; charset=utf-8", b"<html>"));
    }
}
