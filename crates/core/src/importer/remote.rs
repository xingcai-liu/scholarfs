use super::{
    ImportCandidate, dedup_strings, extract_arxiv_id, extract_doi, normalize_arxiv_id,
    normalize_doi, parse_author_name, parse_year,
};
use crate::models::{ItemType, Publication};
use serde_json::Value;
use std::collections::HashMap;
use std::time::Duration;

const USER_AGENT: &str = concat!("ScholarFS/", env!("CARGO_PKG_VERSION"));
const TIMEOUT: Duration = Duration::from_secs(20);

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
    let mut url = reqwest::Url::parse("https://api.crossref.org/works")?;
    url.path_segments_mut()
        .expect("Crossref URL")
        .extend(doi.split('/'));
    let candidate = parse_crossref_response(&fetch_metadata(url)?)?;
    anyhow::ensure!(
        candidate.identifiers.get("doi") == Some(&doi),
        "Crossref 返回的 DOI 与请求 {doi} 不一致"
    );
    Ok(candidate)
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
}
