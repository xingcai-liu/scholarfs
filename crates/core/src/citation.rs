use crate::models::{Author, Item, ItemType};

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

    /// 从配置键还原格式，未知值回落到 APA
    pub fn from_storage_key(key: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|format| format.storage_key() == key.trim().to_lowercase())
            .unwrap_or(CitationFormat::Apa)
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
    fn numbers_multiple_references() {
        let first = sample_item();
        let mut second = sample_item();
        second.title = "BERT".to_string();
        let items = vec![&first, &second];
        let gb = format_items(&items, CitationFormat::GbT7714);
        assert!(gb.starts_with("[1] "));
        assert!(gb.contains("\n\n[2] "));
    }
}
