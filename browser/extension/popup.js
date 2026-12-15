// @ts-check
import { candidates, fromUrl, identifier, readPage } from "./identify.js";

/** @typedef {{ id: string, label: string }} Group */
/** @typedef {{ type: 'preview', library: string, title: string, authors: string[], venue: string, year: number | null, groups: Group[] }} Preview */
/** @typedef {{ type: 'saved', created: boolean }} Saved */
/** @typedef {{ action:'preview', identifier:string } | { action:'save', group_id:string }} Request */

/** @param {string} id */
function element(id) {
  const node = document.getElementById(id);
  if (!node) throw new Error("缺少弹窗控件 " + id);
  return node;
}

const input = /** @type {HTMLInputElement} */ (element("identifier"));
const group = /** @type {HTMLSelectElement} */ (element("group"));
const preview = /** @type {HTMLButtonElement} */ (element("preview"));
const save = /** @type {HTMLButtonElement} */ (element("save"));
const paper = element("paper");
const destination = element("destination");
const status = element("status");

/** @param {Preview | Saved | {error: string}} data @returns {Preview | Saved} */
function validate(data) {
  if (!data || typeof data !== "object") throw new Error("索栈 ScholarFS 未返回有效数据。");
  if ("error" in data && typeof data.error === "string") throw new Error(data.error);
  if ("type" in data) {
    if (data.type === "saved" && typeof data.created === "boolean") return data;
    if (data.type === "preview" && typeof data.library === "string" && data.library.trim()
        && typeof data.title === "string" && data.title.trim() && typeof data.venue === "string"
        && (data.year === null || Number.isInteger(data.year))
        && Array.isArray(data.authors) && data.authors.every(name => typeof name === "string")
        && Array.isArray(data.groups) && data.groups.every(g => g && typeof g.id === "string"
          && g.id && typeof g.label === "string")) return data;
  }
  throw new Error("文献数据不完整，请检查索栈 ScholarFS 和插件版本。");
}

class Connector {
  #port = chrome.runtime.connectNative("org.scholarfs.connector");

  /** @param {Request} message @returns {Promise<Preview | Saved>} */
  send(message) {
    const port = this.#port;
    return new Promise((resolve, reject) => {
      const disconnect = () => {
        const reason = chrome.runtime.lastError?.message || "连接已关闭";
        reject(new Error("请确认已安装并启动新版索栈 ScholarFS，然后重新预览。" + reason));
      };
      port.onDisconnect.addListener(disconnect);
      port.onMessage.addListener(function receive(data) {
        port.onMessage.removeListener(receive);
        port.onDisconnect.removeListener(disconnect);
        try {
          resolve(validate(data));
        } catch (error) {
          reject(error);
        }
      });
      port.postMessage(message);
    });
  }

  close() {
    this.#port.disconnect();
  }
}

/** @type {Connector | null} */
let session = null;

function clearPreview() {
  session?.close();
  session = null;
  paper.hidden = true;
  destination.hidden = true;
  status.textContent = "";
  status.dataset.tone = "";
}

/** @param {Error} error */
function showError(error) {
  clearPreview();
  status.dataset.tone = "error";
  status.textContent = error.message;
}

async function lookup() {
  clearPreview();
  input.disabled = preview.disabled = true;
  try {
    const text = input.value.trim();
    const id = identifier(text) || (/^https?:\/\//i.test(text) ? fromUrl(text) : "");
    if (!id) throw new Error("请输入有效的 DOI 或 arXiv 编号。");
    input.value = id;
    status.textContent = "正在获取论文信息…";
    session = new Connector();
    const data = await session.send({ action: "preview", identifier: id });
    if (data.type !== "preview") throw new Error("预览响应类型错误。");
    element("title").textContent = data.title;
    element("authors").textContent = data.authors.join(" · ");
    element("publication").textContent = [data.venue, data.year].filter(Boolean).join(" · ");
    element("library").textContent = data.library;
    group.replaceChildren(new Option("仅保存到文献库", ""),
      ...data.groups.map(g => new Option(g.label, g.id)));
    paper.hidden = destination.hidden = false;
    status.textContent = "";
  } catch (error) {
    if (!(error instanceof Error)) throw error;
    showError(error);
  } finally {
    input.disabled = preview.disabled = false;
  }
}

async function commit() {
  if (!session || save.disabled) return;
  input.disabled = preview.disabled = save.disabled = group.disabled = true;
  status.textContent = "正在查重并保存…";
  try {
    const result = await session.send({ action: "save", group_id: group.value });
    if (result.type !== "saved") throw new Error("保存回执无效，请检查文献库。");
    session.close();
    session = null;
    element("lookup").hidden = destination.hidden = true;
    status.dataset.tone = "success";
    const target = group.value ? group.selectedOptions[0].label : element("library").textContent;
    status.textContent = (result.created ? "已保存到 " : "文献已存在，已合并到 ") + target;
    element("close").hidden = false;
  } catch (error) {
    if (!(error instanceof Error)) throw error;
    showError(error);
  } finally {
    input.disabled = preview.disabled = save.disabled = group.disabled = false;
  }
}

async function inspectPage() {
  const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
  if (!tab?.id || !tab.url || !/^https?:\/\//i.test(tab.url)) {
    status.textContent = "请打开论文详情页，或在上方输入编号。";
    return;
  }
  const url = new URL(tab.url);
  const direct = fromUrl(tab.url);
  if (direct && (/^(?:www\.|export\.)?arxiv\.org$/i.test(url.hostname)
      || /^(?:dx\.)?doi\.org$/i.test(url.hostname) || /\.pdf$/i.test(url.pathname))) {
    input.value = direct;
    await lookup();
    return;
  }

  const [frame] = await chrome.scripting.executeScript({ target: { tabId: tab.id }, func: readPage });
  if (!frame?.result || !Array.isArray(frame.result.values) || typeof frame.result.canonical !== "string") {
    throw new Error("无法读取页面元数据，请手动输入编号。");
  }
  const ids = candidates(tab.url, frame.result);
  if (ids.length === 1) {
    input.value = ids[0];
    await lookup();
  } else if (ids.length > 1) {
    element("matches").replaceChildren(...ids.map(id => new Option(id, id)));
    status.textContent = "检测到多个编号，请从输入框的列表中选择后预览。";
  } else {
    status.textContent = "未识别到论文编号，可粘贴 DOI 或 arXiv 链接后预览。";
  }
}

input.addEventListener("input", clearPreview);
element("lookup").addEventListener("submit", event => {
  event.preventDefault();
  void lookup();
});
destination.addEventListener("submit", event => {
  event.preventDefault();
  void commit();
});
element("close").addEventListener("click", () => window.close());
input.disabled = preview.disabled = true;
inspectPage().catch(showError).finally(() => { input.disabled = preview.disabled = false; });
