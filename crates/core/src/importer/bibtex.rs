use super::{
    ImportCandidate, dedup_strings, extract_arxiv_id, extract_doi, normalize_arxiv_id,
    normalize_whitespace, parse_author_name, parse_year, strip_braces,
};
use crate::models::{ItemType, Publication};
use std::collections::HashMap;

/// 解析 BibTeX：逐条读取 `@type{key, field = {value}, ...}`
pub fn parse_bibtex(content: &str) -> Vec<ImportCandidate> {
    let chars: Vec<char> = content.chars().collect();
    let mut candidates = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '@' {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        while j < chars.len() && (chars[j].is_ascii_alphanumeric() || chars[j] == '_') {
            j += 1;
        }
        let entry_type: String = chars[i + 1..j]
            .iter()
            .collect::<String>()
            .to_ascii_lowercase();
        while j < chars.len() && chars[j].is_whitespace() {
            j += 1;
        }
        if j >= chars.len() || (chars[j] != '{' && chars[j] != '(') {
            i = j.max(i + 1);
            continue;
        }
        let open = chars[j];
        let close = if open == '{' { '}' } else { ')' };
        let Some(end) = find_matching(&chars, j, open, close) else {
            break;
        };
        let body: String = chars[j + 1..end].iter().collect();
        if !matches!(entry_type.as_str(), "comment" | "string" | "preamble")
            && let Some(candidate) = parse_entry(&entry_type, &body)
        {
            candidates.push(candidate);
        }
        i = end + 1;
    }
    candidates
}

/// 从 open_index 处的开括号找到配对的闭括号，跳过花括号嵌套与引号内容
fn find_matching(chars: &[char], open_index: usize, open: char, close: char) -> Option<usize> {
    let mut depth = 0i32;
    let mut in_quote = false;
    let mut escaped = false;
    for (offset, &c) in chars.iter().enumerate().skip(open_index) {
        if escaped {
            escaped = false;
            continue;
        }
        if c == '\\' {
            escaped = true;
            continue;
        }
        if in_quote {
            if c == '"' {
                in_quote = false;
            }
            continue;
        }
        if c == '"' {
            in_quote = true;
            continue;
        }
        if c == open {
            depth += 1;
        } else if c == close {
            depth -= 1;
            if depth == 0 {
                return Some(offset);
            }
        }
    }
    None
}

fn split_key(body: &str) -> (String, &str) {
    let mut depth = 0i32;
    for (index, c) in body.char_indices() {
        match c {
            '{' => depth += 1,
            '}' => depth -= 1,
            ',' if depth == 0 => {
                return (body[..index].trim().to_string(), &body[index + 1..]);
            }
            _ => {}
        }
    }
    (String::new(), body)
}

fn parse_fields(input: &str) -> HashMap<String, String> {
    let chars: Vec<char> = input.chars().collect();
    let mut fields = HashMap::new();
    let mut i = 0;
    while i < chars.len() {
        while i < chars.len() && (chars[i].is_whitespace() || chars[i] == ',') {
            i += 1;
        }
        if i >= chars.len() {
            break;
        }
        let name_start = i;
        while i < chars.len() && chars[i] != '=' && !chars[i].is_whitespace() {
            i += 1;
        }
        let name: String = chars[name_start..i]
            .iter()
            .collect::<String>()
            .trim()
            .to_ascii_lowercase();
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        if i >= chars.len() || chars[i] != '=' {
            continue;
        }
        i += 1;
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }

        let value = if i < chars.len() && chars[i] == '{' {
            let Some(end) = find_matching(&chars, i, '{', '}') else {
                break;
            };
            let value: String = chars[i + 1..end].iter().collect();
            i = end + 1;
            value
        } else if i < chars.len() && chars[i] == '"' {
            i += 1;
            let start = i;
            while i < chars.len() && chars[i] != '"' {
                i += 1;
            }
            let value: String = chars[start..i].iter().collect();
            i += 1;
            value
        } else {
            let start = i;
            while i < chars.len() && chars[i] != ',' {
                i += 1;
            }
            chars[start..i].iter().collect()
        };

        if !name.is_empty() {
            fields
                .entry(name)
                .or_insert_with(|| value.trim().to_string());
        }
    }
    fields
}

fn parse_entry(entry_type: &str, body: &str) -> Option<ImportCandidate> {
    let (citekey, fields_body) = split_key(body);
    let fields = parse_fields(fields_body);

    let title = fields.get("title")?;
    let title = normalize_whitespace(&strip_braces(title));
    if title.is_empty() {
        return None;
    }

    let mut identifiers = HashMap::new();
    if let Some(doi) = fields
        .get("doi")
        .map(|doi| super::normalize_doi(doi))
        .filter(|doi| !doi.is_empty())
        .or_else(|| fields.get("url").and_then(|url| extract_doi(url)))
    {
        if let Some(arxiv) = doi.strip_prefix("10.48550/arxiv.") {
            identifiers.insert("arxiv".to_string(), normalize_arxiv_id(arxiv));
        }
        identifiers.insert("doi".to_string(), doi);
    }
    let arxiv = fields
        .get("eprint")
        .and_then(|eprint| normalize_arxiv_hint(eprint, fields.get("archiveprefix")))
        .or_else(|| {
            fields
                .get("journal")
                .or_else(|| fields.get("note"))
                .and_then(|value| extract_arxiv_id(value))
        });
    if let Some(arxiv) = arxiv {
        identifiers.insert("arxiv".to_string(), arxiv);
    }
    if let Some(url) = fields.get("url") {
        identifiers.insert("url".to_string(), url.to_string());
    }

    let authors = fields
        .get("author")
        .map(|value| {
            split_authors(value)
                .iter()
                .filter_map(|name| parse_author_name(name))
                .collect()
        })
        .unwrap_or_default();

    let keywords: Vec<String> = fields
        .get("keywords")
        .map(|value| {
            value
                .split([';', ','])
                .map(str::trim)
                .filter(|keyword| !keyword.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();

    let venue = fields
        .get("journal")
        .or_else(|| fields.get("booktitle"))
        .or_else(|| fields.get("publisher"))
        .or_else(|| fields.get("school"))
        .map(|value| normalize_whitespace(&strip_braces(value)))
        .unwrap_or_default();

    let has_arxiv = identifiers.contains_key("arxiv");
    for (name, field_name) in [("isbn", "isbn"), ("pmid", "pmid")] {
        if let Some(value) = fields.get(field_name).map(|value| strip_braces(value))
            && !value.trim().is_empty()
        {
            identifiers.insert(name.to_string(), value.trim().to_string());
        }
    }

    let field = |name: &str| {
        fields
            .get(name)
            .map(|value| normalize_whitespace(&strip_braces(value)))
            .unwrap_or_default()
    };
    let publication = Publication {
        volume: field("volume"),
        issue: fields
            .get("number")
            .map(|value| normalize_whitespace(&strip_braces(value)))
            .unwrap_or_default(),
        pages: field("pages"),
        num_pages: field("numpages"),
        publisher: field("publisher"),
        place: field("address"),
        edition: field("edition"),
        series: field("series"),
        series_number: field("seriesnumber"),
        journal_abbreviation: field("journalabbreviation"),
        issn: field("issn"),
        isbn: field("isbn"),
        language: field("language"),
        short_title: field("shorttitle"),
        section: field("section"),
        conference_name: field("eventtitle"),
        ..Default::default()
    };

    Some(ImportCandidate {
        item_type: bib_item_type(entry_type, has_arxiv),
        title,
        authors,
        year: fields
            .get("year")
            .and_then(|year| parse_year(year))
            .or_else(|| fields.get("date").and_then(|date| parse_year(date))),
        venue,
        publication,
        identifiers,
        abstract_text: fields
            .get("abstract")
            .map(|value| normalize_whitespace(&strip_braces(value)))
            .unwrap_or_default(),
        keywords: dedup_strings(&keywords),
        notes: fields
            .get("note")
            .map(|value| strip_braces(value).trim().to_string())
            .unwrap_or_default(),
        citekey,
        attachments: Vec::new(),
        source: String::new(),
    })
}

fn normalize_arxiv_hint(eprint: &str, archive_prefix: Option<&String>) -> Option<String> {
    let is_arxiv = archive_prefix.is_some_and(|prefix| prefix.eq_ignore_ascii_case("arxiv"))
        || eprint.to_ascii_lowercase().contains("arxiv");
    if !is_arxiv {
        return None;
    }
    extract_arxiv_id(eprint).or_else(|| {
        let normalized = normalize_arxiv_id(eprint);
        (!normalized.is_empty()).then_some(normalized)
    })
}

fn split_authors(value: &str) -> Vec<String> {
    let mut authors = Vec::new();
    let mut current = String::new();
    for token in value.split_whitespace() {
        if token.eq_ignore_ascii_case("and") {
            if !current.trim().is_empty() {
                authors.push(current.trim().to_string());
            }
            current.clear();
        } else {
            if !current.is_empty() {
                current.push(' ');
            }
            current.push_str(token);
        }
    }
    if !current.trim().is_empty() {
        authors.push(current.trim().to_string());
    }
    authors
}

fn bib_item_type(entry_type: &str, has_arxiv: bool) -> ItemType {
    if has_arxiv || entry_type.contains("preprint") {
        return ItemType::Preprint;
    }
    match entry_type {
        "article" => ItemType::JournalArticle,
        "inproceedings" | "conference" | "incollection" => ItemType::ConferencePaper,
        "book" | "booklet" | "manual" | "proceedings" => ItemType::Book,
        "techreport" => ItemType::Report,
        "dataset" => ItemType::Dataset,
        "software" => ItemType::Software,
        _ => ItemType::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
@article{vaswani2017attention,
  title = {Attention Is All You Need},
  author = {Vaswani, Ashish and Shazeer, Noam and others},
  journal = {Advances in Neural Information Processing Systems},
  year = {2017},
  doi = {10.48550/arXiv.1706.03762},
  keywords = {transformer, attention},
  abstract = {The dominant sequence transduction models are based on recurrent networks.}
}

@misc{lecun1998mnist,
  title = "The {MNIST} database of handwritten digits",
  author = "LeCun, Yann and Cortes, Corinna",
  year = "1998",
  url = {http://yann.lecun.com/exdb/mnist/}
}
"#;

    #[test]
    fn parses_bibtex_entries() {
        let candidates = parse_bibtex(SAMPLE);
        assert_eq!(candidates.len(), 2);
        let first = &candidates[0];
        assert_eq!(first.title, "Attention Is All You Need");
        assert_eq!(first.citekey, "vaswani2017attention");
        assert_eq!(first.year, Some(2017));
        assert_eq!(first.authors.len(), 2);
        assert_eq!(first.authors[0].last, "Vaswani");
        assert_eq!(first.item_type, ItemType::Preprint);
        assert_eq!(
            first.identifiers.get("doi").map(String::as_str),
            Some("10.48550/arxiv.1706.03762")
        );
        assert_eq!(first.keywords, vec!["transformer", "attention"]);

        let second = &candidates[1];
        assert_eq!(second.title, "The MNIST database of handwritten digits");
        assert_eq!(second.year, Some(1998));
        assert_eq!(second.item_type, ItemType::Other);
    }
}
