// @ts-check

/** @param {string} value */
export function identifier(value) {
  const text = value.trim();
  const arxiv = text.replace(/^(?:arxiv:\s*|https?:\/\/(?:www\.|export\.)?arxiv\.org\/(?:abs|pdf|html)\/|(?:https?:\/\/doi\.org\/)?10\.48550\/arxiv\.)/i, "")
    .split(/[?#]/)[0].replace(/(?:\.pdf|\/)$/i, "");
  if (/^(?:\d{4}\.\d{4,5}|[a-z][\w.-]*\/\d{7})(?:v\d+)?$/i.test(arxiv)) {
    return arxiv.replace(/v\d+$/i, "").toLowerCase();
  }

  const doi = text.replace(/^(?:doi:\s*|https?:\/\/(?:dx\.)?doi\.org\/)/i, "");
  return /^10\.\d{4,9}\/[^\s?#]+$/i.test(doi) ? doi.toLowerCase() : "";
}

/** @param {string} url */
export function fromUrl(url) {
  const page = new URL(url);
  if (!["https:", "http:"].includes(page.protocol)) return "";
  if (/^(?:www\.|export\.)?arxiv\.org$/i.test(page.hostname)) return identifier(url);
  const match = page.pathname.match(/\/(10\.\d{4,9}\/.+)$/i);
  if (!match) return "";
  const path = match[1].replace(/\/(?:abstract|full|pdf|epdf)\/?$/i, "").replace(/\/$/, "");
  return identifier(decodeURIComponent(path));
}

/** 由 scripting.executeScript 在隔离环境执行，仅提取论文自身的元数据。 */
export function readPage() {
  const selectors = ["citation_arxiv_id", "citation_doi", "prism.doi", "dc.identifier",
    "dc.identifier.doi", "dc.identifier.uri", "bepress_citation_doi", "doi"];
  const values = Array.from(document.querySelectorAll("meta[content]"))
    .filter(node => selectors.includes((node.getAttribute("name") || node.getAttribute("property") || "").toLowerCase()))
    .map(node => node.getAttribute("content")?.trim() || "")
    .filter(value => value && value.length <= 512).slice(0, 32);
  const canonical = document.querySelector('link[rel="canonical"]')?.getAttribute("href");
  return { values, canonical: canonical ? new URL(canonical, document.baseURI).href : "" };
}

/** @param {string} url @param {ReturnType<typeof readPage>} page */
export function candidates(url, page) {
  const primary = fromUrl(url);
  if (/^(?:www\.|export\.)?arxiv\.org$/i.test(new URL(url).hostname) && primary) return [primary];
  const ids = [...new Set(page.values.map(identifier).filter(Boolean))];
  if (ids.length) return ids;
  const link = page.canonical ? fromUrl(page.canonical) : primary;
  return link || primary ? [link || primary] : [];
}
