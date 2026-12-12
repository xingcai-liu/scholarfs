use super::{
    ImportCandidate, dedup_strings, extract_arxiv_id, extract_doi, normalize_arxiv_id,
    normalize_whitespace, parse_author_name, parse_year,
};
use crate::models::{ItemType, Publication};
use std::collections::HashMap;

type Records = Vec<HashMap<String, Vec<String>>>;

/// 解析 RIS：每条记录以 `TY  - ` 开始、`ER  - ` 结束，续行以空格开头
pub fn parse_ris(content: &str) -> Vec<ImportCandidate> {
    let content = content.trim_start_matches('\u{feff}');
    parse_records(content)
        .iter()
        .filter_map(record_to_candidate)
        .collect()
}

fn parse_records(content: &str) -> Records {
    let mut records = Records::new();
    let mut current: Option<HashMap<String, Vec<String>>> = None;
    let mut last_tag: Option<String> = None;

    for line in content.lines() {
        let line = line.trim_end_matches('\r');
        if line.trim().is_empty() {
            continue;
        }
        if let Some((tag, value)) = split_tag(line) {
            match tag {
                "TY" => {
                    if let Some(record) = current.take()
                        && !record.is_empty()
                    {
                        records.push(record);
                    }
                    let mut record = HashMap::new();
                    record.insert("TY".to_string(), vec![value.to_string()]);
                    current = Some(record);
                    last_tag = Some("TY".to_string());
                }
                "ER" => {
                    if let Some(record) = current.take() {
                        records.push(record);
                    }
                    last_tag = None;
                }
                _ => {
                    if let Some(record) = current.as_mut() {
                        record
                            .entry(tag.to_string())
                            .or_default()
                            .push(value.trim().to_string());
                        last_tag = Some(tag.to_string());
                    }
                }
            }
            continue;
        }
        // 续行：拼接到上一个标签的值
        if (line.starts_with(' ') || line.starts_with('\t'))
            && let (Some(record), Some(tag)) = (current.as_mut(), last_tag.as_ref())
            && let Some(values) = record.get_mut(tag)
            && let Some(last) = values.last_mut()
        {
            last.push(' ');
            last.push_str(line.trim());
        }
    }
    if let Some(record) = current {
        records.push(record);
    }
    records
}

/// `TY  - JOUR` → ("TY", "JOUR")
fn split_tag(line: &str) -> Option<(&str, &str)> {
    let bytes = line.as_bytes();
    if bytes.len() < 6 || !bytes[0].is_ascii_alphanumeric() || !bytes[1].is_ascii_alphanumeric() {
        return None;
    }
    if &line[2..6] != "  - " {
        return None;
    }
    Some((&line[..2], line[6..].trim()))
}

fn first<'a>(record: &'a HashMap<String, Vec<String>>, tags: &[&str]) -> Option<&'a str> {
    tags.iter().find_map(|tag| {
        record
            .get(*tag)
            .and_then(|values| values.iter().find(|value| !value.trim().is_empty()))
            .map(String::as_str)
    })
}

fn all<'a>(record: &'a HashMap<String, Vec<String>>, tags: &[&str]) -> Vec<&'a str> {
    tags.iter()
        .flat_map(|tag| record.get(*tag).into_iter().flatten())
        .map(String::as_str)
        .filter(|value| !value.trim().is_empty())
        .collect()
}

fn record_to_candidate(record: &HashMap<String, Vec<String>>) -> Option<ImportCandidate> {
    let title = first(record, &["TI", "T1", "BT"])?;
    let title = normalize_whitespace(title);
    if title.is_empty() {
        return None;
    }

    let ris_type = first(record, &["TY"]).unwrap_or("GEN");
    let venue = first(record, &["JO", "JF", "JA", "T2"])
        .unwrap_or_default()
        .to_string();

    let mut identifiers = HashMap::new();
    let mut doi = first(record, &["DO"])
        .map(str::to_string)
        .or_else(|| first(record, &["UR"]).and_then(extract_doi));
    if let Some(value) = doi.as_mut() {
        *value = super::normalize_doi(value);
        if let Some(arxiv) = value.strip_prefix("10.48550/arxiv.") {
            identifiers.insert("arxiv".to_string(), normalize_arxiv_id(arxiv));
        }
        identifiers.insert("doi".to_string(), value.clone());
    }
    if !identifiers.contains_key("arxiv")
        && let Some(arxiv) = first(record, &["AN", "UR"]).and_then(extract_arxiv_id)
    {
        identifiers.insert("arxiv".to_string(), arxiv);
    }
    if let Some(url) = first(record, &["UR"]) {
        identifiers.insert("url".to_string(), url.to_string());
    }

    let authors: Vec<_> = all(record, &["AU", "A1"])
        .into_iter()
        .filter_map(parse_author_name)
        .collect();

    let keywords: Vec<String> = all(record, &["KW"])
        .into_iter()
        .flat_map(|value| value.split([';', '；']))
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .collect();

    let notes = all(record, &["N1"]).join("\n\n");
    let item_type = ris_item_type(ris_type, &identifiers);

    let mut publication = Publication {
        volume: first(record, &["VL"]).unwrap_or_default().to_string(),
        issue: first(record, &["IS"]).unwrap_or_default().to_string(),
        pages: ris_pages(record),
        publisher: first(record, &["PB"]).unwrap_or_default().to_string(),
        place: first(record, &["CY", "PP"]).unwrap_or_default().to_string(),
        edition: first(record, &["ET"]).unwrap_or_default().to_string(),
        series: first(record, &["T3"]).unwrap_or_default().to_string(),
        journal_abbreviation: first(record, &["J2"]).unwrap_or_default().to_string(),
        short_title: first(record, &["ST"]).unwrap_or_default().to_string(),
        language: first(record, &["LA"]).unwrap_or_default().to_string(),
        ..Default::default()
    };
    if let Some(sn) = first(record, &["SN"]) {
        if matches!(item_type, ItemType::Book | ItemType::Report) {
            publication.isbn = sn.to_string();
            identifiers.insert("isbn".to_string(), sn.to_string());
        }
        publication.issn = sn.to_string();
    }
    if let Some(pmid) = first(record, &["AN"]).filter(|value| value.chars().all(|c| c.is_ascii_digit()))
    {
        identifiers.insert("pmid".to_string(), pmid.to_string());
    }

    Some(ImportCandidate {
        item_type,
        title,
        authors,
        year: first(record, &["PY", "Y1", "DA"]).and_then(parse_year),
        venue,
        publication,
        identifiers,
        abstract_text: first(record, &["AB", "N2"]).unwrap_or_default().to_string(),
        keywords: dedup_strings(&keywords),
        notes,
        citekey: String::new(),
        attachments: Vec::new(),
        source: String::new(),
    })
}

/// RIS 的起止页分别是 SP / EP，没有 EP 时直接使用 SP
fn ris_pages(record: &HashMap<String, Vec<String>>) -> String {
    let start = first(record, &["SP"]).unwrap_or_default();
    let end = first(record, &["EP"]).unwrap_or_default();
    match (start.is_empty(), end.is_empty()) {
        (false, false) => format!("{start}-{end}"),
        (false, true) => start.to_string(),
        _ => end.to_string(),
    }
}

fn ris_item_type(ris_type: &str, identifiers: &HashMap<String, String>) -> ItemType {
    if identifiers.contains_key("arxiv") {
        return ItemType::Preprint;
    }
    match ris_type.to_ascii_uppercase().as_str() {
        "JOUR" | "JFULL" | "EJOUR" => ItemType::JournalArticle,
        "CONF" | "CPAPER" | "CONFERENCE" => ItemType::ConferencePaper,
        "BOOK" | "EBOOK" | "CHAP" | "ENCYC" => ItemType::Book,
        "RPRT" | "STAND" => ItemType::Report,
        "DATA" => ItemType::Dataset,
        "COMP" | "SFTWR" => ItemType::Software,
        "UNPB" => ItemType::Preprint,
        _ => ItemType::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_BODY: &str = r#"TY  - JOUR
AU  - Vaswani, Ashish
AU  - Shazeer, Noam
TI  - Attention Is All You Need
JO  - NeurIPS
VL  - 30
IS  - 2
SP  - 5998
EP  - 6008
PY  - 2017
DO  - 10.48550/arXiv.1706.03762
KW  - deep learning
KW  - transformer; attention
AB  - The dominant sequence transduction models
   are based on recurrent networks.
ER  - 
"#;

    #[test]
    fn parses_ris_record() {
        let content = format!("\u{feff}{SAMPLE_BODY}");
        let candidates = parse_ris(&content);
        assert_eq!(candidates.len(), 1);
        let candidate = &candidates[0];
        assert_eq!(candidate.title, "Attention Is All You Need");
        assert_eq!(candidate.authors.len(), 2);
        assert_eq!(candidate.authors[0].last, "Vaswani");
        assert_eq!(candidate.authors[0].first, "Ashish");
        assert_eq!(candidate.year, Some(2017));
        assert_eq!(candidate.venue, "NeurIPS");
        assert_eq!(candidate.publication.volume, "30");
        assert_eq!(candidate.publication.issue, "2");
        assert_eq!(candidate.publication.pages, "5998-6008");
        assert_eq!(candidate.item_type, ItemType::Preprint);
        assert_eq!(
            candidate.identifiers.get("arxiv").map(String::as_str),
            Some("1706.03762")
        );
        assert_eq!(
            candidate.abstract_text,
            "The dominant sequence transduction models are based on recurrent networks."
        );
        assert_eq!(
            candidate.keywords,
            vec!["deep learning", "transformer", "attention"]
        );
    }

    #[test]
    fn parses_multiple_records() {
        let content = "TY  - BOOK\nTI  - First Book\nPY  - 2001\nER  - \n\n\
TY  - CONF\nTI  - Second Paper\nPY  - 2002\nER  - \n";
        let candidates = parse_ris(content);
        assert_eq!(candidates.len(), 2);
        assert_eq!(candidates[1].title, "Second Paper");
        assert_eq!(candidates[1].item_type, ItemType::ConferencePaper);
    }
}
