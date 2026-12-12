import test from "node:test";
import assert from "node:assert/strict";
import { candidates, identifier, fromUrl } from "./extension/identify.js";

test("Prefer article metadata to links and keep ambiguous records separate", () => {
  const page = {
    values: ["10.1002/Abc.12", "https://doi.org/10.1002/abc.12", "ISSN 1234-5678"],
    canonical: "https://example.org/doi/10.1234/another",
  };
  assert.deepEqual(candidates("https://example.org/article", page), ["10.1002/abc.12"]);
  assert.deepEqual(candidates("https://example.org/article", {
    ...page, values: [...page.values, "doi:10.1234/other"]
  }), ["10.1002/abc.12", "10.1234/other"]);
  assert.deepEqual(candidates("https://example.org/article", { values: [], canonical: "" }), []);
});

test("Identify DOI links and arXiv abstracts, versions, PDFs and pre-2007 papers", () => {
  assert.equal(fromUrl("https://example.org/doi/full/10.1002/ABC.12?download=1"), "10.1002/abc.12");
  assert.equal(fromUrl("https://arxiv.org/pdf/1706.03762v7.pdf"), "1706.03762");
  assert.equal(identifier("arXiv:hep-th/9901001v2"), "hep-th/9901001");
  assert.equal(identifier("https://doi.org/10.48550/arXiv.1706.03762"), "1706.03762");
  assert.equal(identifier("chapter 10.1234/page"), "");
  assert.equal(identifier("10.123/x"), "");
  assert.deepEqual(candidates("https://arxiv.org/abs/1706.03762", {
    values: ["10.1234/other"], canonical: ""
  }), ["1706.03762"]);
});
