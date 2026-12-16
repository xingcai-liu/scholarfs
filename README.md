# 索栈 ScholarFS

> 本地优先的学术文献栈。

索栈 ScholarFS（以下简称索栈）是一款本地优先的文献管理桌面应用，面向科研工作流与 AI 智能体：文献以纯 JSON 文件保存，界面用 Rust + GPUI 构建，并内置全文检索、PDF 文本抽取、引文导出和 Chrome / Edge 浏览器连接器。

数据完全保存在本机，不依赖云端账号；外部程序或智能体可以直接读写文献库中的 JSON 文件，索栈会监听文件变化并自动刷新界面。除按 DOI / arXiv 抓取元数据时会访问 Crossref 与 arXiv 外，应用不需要联网。

- 仓库：<https://gitee.com/xingcailiu/scholarfs>
- 许可证：木兰宽松许可证，第2版（Mulan PSL v2）
- 当前版本：0.4.0（Windows）

## 功能概览

- **三栏工作台**：左侧导航与分组树，中间虚拟滚动条目表，右侧条目详情。
- **组织方式**：智能视图（全部条目 / 未分类 / AI 已解析）、学科分类树、自定义分组树、标签。
- **灵活检索**：标题、作者、期刊、关键词与 PDF 全文的联合检索。
- **完整元数据**：卷、期、页码、出版社、ISSN / ISBN、语言、丛书等出版字段，空字段默认隐藏。
- **多来源导入**：RIS、BibTeX、Zotero 数据库、剪贴板中的 DOI / arXiv 编号，以及浏览器插件。
- **自动查重合并**：按 DOI → arXiv → 规范化标题 + 年份判定重复，命中后只补充空字段，不覆盖手填内容。
- **引文与导出**：内置 APA、MLA、Chicago、GB/T 7714、BibTeX、RIS，并支持在 `citation_styles.json` 中自定义模板。
- **Word 联动**：把选中条目作为文内引文插入 Word / WPS 光标处，一键生成或更新文末文献列表。
- **附件管理**：拖入 PDF 自动归档，支持链接附件转存、PDF 全文抽取与公式笔记预览。
- **浏览器连接器**：在论文详情页一键识别 DOI / arXiv，预览后保存到指定分组。

## 系统要求

| 用途 | 要求 |
| --- | --- |
| 运行桌面端 | Windows 10 / 11，x64 或 arm64 |
| Word 联动 | 已安装并打开 Word 2010+ 或 WPS 文字（不需要插件、宏或联网） |
| 浏览器插件 | Chrome 或 Edge（Chromium 内核，Manifest V3） |
| 从源码构建 | Rust 1.85+（edition 2024），Windows MSVC 工具链 |
| 打包发行版 | PowerShell 7；生成安装程序需要 Inno Setup 6（可选） |
| 插件单元测试 | Node.js 20+（可选） |

## 安装

### 使用安装包

运行 `ScholarFS-<版本>-windows-<架构>-setup.exe`（例如 `ScholarFS-0.4.0-windows-x64-setup.exe`）：

- 按当前用户安装，无需管理员权限，默认目录为 `%LOCALAPPDATA%\Programs\ScholarFS`。
- 自动为 Chrome 和 Edge 注册浏览器 Native Messaging 主机，卸载时自动清理。
- 首次启动会在安装目录下创建文献库 `MyScholarLibrary`。

### 使用便携版

解压 `ScholarFS-<版本>-windows-<架构>.zip` 后：

1. 在解压目录运行一次 `Register-Connector.ps1`，为当前用户注册浏览器通信主机。
2. 双击 `ScholarFS.exe` 启动。
3. 文献库位于 `ScholarFS.exe` 同目录的 `MyScholarLibrary/`。

便携版目录移动或改名后需要重新运行 `Register-Connector.ps1`，否则浏览器插件无法连接。

### 从源码运行

```powershell
git clone git@gitee.com:xingcailiu/scholarfs.git
cd scholarfs
cargo run --release -p scholarfs-app
```

启动后会在仓库根目录创建 `MyScholarLibrary/`。调试构建保留控制台输出，Release 构建不弹控制台窗口。

### 构建发行包

```powershell
# 桌面端 + 浏览器插件 + 安装程序
pwsh ./scripts/package-windows.ps1

# 只打包浏览器插件（扩展 + Native Messaging 主机）
pwsh ./scripts/package-browser.ps1
```

产物输出到 `dist/`：

| 命令 | 产物 |
| --- | --- |
| `package-windows.ps1` | `ScholarFS-<版本>-windows-<架构>/`、同名 `.zip`，检测到 Inno Setup 时还会生成 `-setup.exe` |
| `package-browser.ps1` | `ScholarFS-Connector-<版本>-windows-<架构>/` 与同名 `.zip` |
| `release.ps1` | 可选自动更新版本号；调用前两套脚本，把产物复制到 `release/` 存档并直接生成 `release/SHA256SUMS-<版本>.txt` 和汇总各版本变动的 `release/change.log`，可选创建、推送标签 |

常用参数：两套脚本都支持 `-Target aarch64-pc-windows-msvc` 指定目标架构、`-SkipBuild` 复用已有产物、`-NoZip` 不生成压缩包；`package-windows.ps1` 还支持 `-NoInstaller` 跳过安装程序。

发布前推荐使用 `release.ps1`，它会校验版本、运行测试、打包并生成校验和；传入 `-Version` 时还会自动更新版本文件并提交。

```powershell
# 自动更新版本号，测试、打包、生成 SHA256，并创建 v0.3.1 标签
pwsh ./scripts/release.ps1 -Version 0.3.1

# 使用当前版本完整发布
pwsh ./scripts/release.ps1

# 只生成产物，不检查工作区、不创建标签（版本文件也不会提交）
pwsh ./scripts/release.ps1 -Version 0.3.1 -NoTag

# 创建标签后推送当前分支和标签到 gitee
pwsh ./scripts/release.ps1 -Push
```

`-Version` 会同步更新 `Cargo.toml`、`Cargo.lock`、`browser/extension/manifest.json` 和 `README.md`；非 `-NoTag` 模式下会自动提交 `chore(release): 发布 v<版本>`。工作区存在未提交修改时，脚本会拒绝打标签。

## 使用

### 界面

- **左栏**
  - 顶部显示库名、条目数与分组数。
  - 智能视图：全部条目、未分类、AI 已解析。
  - 树形分区：学科分类、自定义分组、标签（默认收起）。
  - 右键分组可新建子分组、重命名、删除；删除分组时子分组自动上移。
  - 左栏底部提供「设置」与「帮助」；「帮助」菜单包含文档、检查更新与关于。
- **中栏**
  - 搜索框支持标题、作者、期刊、关键词与全文。
  - 「导入」按钮直接点击时抓取剪贴板中的 DOI / arXiv；下拉菜单可选择从文件导入、从 Zotero 导入。
  - 「新建」创建空白条目，「操作」提供条目级批量操作（含依次尝试 URL / DOI 打开链接）。
  - 表格展示类型、标题、第一作者、年份、期刊 / 来源、附件标记与 AI 状态；支持多选，点击列标题可切换排序（再次点击翻转升降序），也可在「设置 → 视图」中配置显示列与排序。
  - 右键菜单提供条目级操作，如删除、合并、导出、打开附件目录等。
- **右栏**
  - 「元数据」「AI 笔记」「JSON 源码」三个视图。
  - 元数据默认隐藏空字段，可点击「显示全部字段」展开；修改后约 500 毫秒自动保存，切换条目时立即保存。
  - 「AI 笔记」渲染 Markdown 与 `$$...$$` 数学公式。
  - 「JSON 源码」保存前按 `Item` 结构强校验，校验通过后回填表单。
  - 底部可打开 PDF、按 DOI 更新字段、获取PDF、打开链接。

三栏之间的分隔线可以拖动，调整左右栏宽度。

### 导入文献

从「导入」下拉菜单选择：

1. **从文件导入（RIS / BibTeX）**：选择 `.ris`、`.bib` 或 `.bibtex` 文件。
2. **从 Zotero 导入**：选择 Zotero 数据目录中的 `zotero.sqlite`。Zotero 库以只读方式打开，条目、分组层级与附件一起迁移；附件默认以链接方式挂载，之后可在「操作」中批量转存到本地 `storage/`。
3. **从剪贴板抓取 DOI / arXiv**：复制 DOI、arXiv 编号或对应链接后点击导入（直接点击「导入」按钮即可）。

导入时自动查重：

- 先比对 DOI，再比对 arXiv 编号，最后比对规范化标题 + 年份。
- 命中已有条目时只补全空字段、合并关键词与附件，不会覆盖手动填写的内容。
- 批量导入超过 50 条时默认跳过 PDF 全文抽取，避免任务队列过载。

### 编辑与整理

- 直接将条目从中间列表拖到左侧分组即可归类。
- 在「类型」列勾选复选框可多选；工具栏「操作」和行右键菜单对勾选条目生效，未勾选时回退到当前选中行。
- 「标签」输入框维护自定义标签，关键词会自动并入标签；左栏「标签」分区可按标签筛选。
- 详情面板可拖入 PDF 或其他附件，文件会复制到 `storage/<条目 ID>/`，并按配置自动抽取全文。

### 引文、导出与条目操作

- 按 `Ctrl+Shift+C` 使用设置中的默认格式复制引文。
- 「操作」菜单支持复制引文、导出 BibTeX / RIS、合并条目、删除条目、按 DOI 更新字段、转存链接附件。
- 合并条目时以右键行为主条目，合并关键词、附件、标识符与笔记，并转移分组归属。
- 删除条目会同时清理 FTS 索引、分组成员关系和当前存储目录下的托管附件。

### 与 Word 联动

中栏工具栏的「Word」按钮默认把勾选（或当前选中）的文献作为一条文内引文插入 Word / WPS 文字的光标处，下拉菜单提供另外两个命令：

| 命令 | 作用 |
| --- | --- |
| 插入到 Word（主按钮） | 在光标处插入 `(Vaswani & Shazeer, 2017)` 或 `[1]`，多条文献合并成一条引文 |
| 更新引用与文献列表 | 按文献库中的最新元数据重排编号、重渲染全部引用，并刷新已有的文献列表 |
| 插入文献列表 | 在文档末尾生成「参考文献」列表；已存在列表时只做更新 |

实现与行为：

- 每条引文在文档里是一个 ADDIN 域，只记录条目 ID 与引文格式键，渲染结果放在紧随其后的书签中；更新时按 ID 取最新元数据，因此改了标题、作者或页码后重新更新即可同步。
- 不需要安装 Office 插件、启用宏或开放任何网络端口，通过系统 COM 直接操作已打开的文档。
- 数字制（GB/T 7714 以及自定义样式中的 `{index}`）按条目在文档中首次出现的顺序编号，连续编号会压缩成 `[1-3]` 这样的区间。
- 作者-年份制的文献列表按首位作者、年份、标题排序；数字制按编号排序。
- 更新使用「设置」中的当前默认引文格式，可以直接把文档从 APA 换成 GB/T 7714。
- 条目已从库中删除时，对应位置显示占位文本，并在状态栏提示数量。

限制：

- 需要先打开 Word 或 WPS 文字以及文档，程序不会自动启动它们；不支持 Word Online 与 macOS。
- 软件与 Word 的权限级别需一致（一方以管理员身份运行时连接会失败）。
- BibTeX、RIS 是整库交换格式，没有文内引文，请先在「设置」中切换到 APA、GB/T 7714 等格式。

### 设置与帮助

左栏底部点击「设置」打开设置面板，包含三个分面板：

- **文献库设置**：文献库名称（仅影响显示）、附件存储目录（相对库目录或绝对路径；只影响后续归档，已有附件保持原路径）、是否自动提取 PDF 全文。
- **引文设置**：默认引文格式（下拉选择内置或自定义格式）、打开与重新加载样式文件。
- **视图**：选择中间栏显示哪些列（至少保留一列；隐藏「类型」列时勾选框移到标题列前）、排序字段、升序 / 降序，以及一键「恢复默认排序」（按年份降序）。

设置保存到 `config.json`，立即生效。「帮助」按钮旁的菜单提供「文档」（打开仓库 README）、「检查更新」与「关于」（软件名称、版本、许可、版权、作者与 Gitee 链接）。启动时会静默查询 Gitee 发布页；发现新版本时「检查更新」会加粗并在括号中显示版本号，点击即可打开发布页。

### 自定义引文格式

内置格式保存在程序中；自定义格式保存在文献库根目录的 `citation_styles.json`。在「设置 → 引文设置」中点击「打开样式文件」会在文件不存在时生成示例，编辑保存后点击「重新加载」即可出现在默认引文格式下拉框中。

```json
{
  "styles": [
    {
      "key": "ieee",
      "label": "IEEE",
      "file_extension": "txt",
      "file_label": "纯文本引文",
      "template": "[{index}] {authors_last_first}. \"{title}\", {venue}, {year}, {volume}({issue}): {pages}. DOI: {doi}",
      "in_text_template": "[{index}]"
    }
  ]
}
```

- `key` 必须唯一，不能与内置键 `apa`、`mla`、`chicago`、`gbt7714`、`bibtex`、`ris` 重复。
- `file_extension` 与 `file_label` 可省略，默认分别为 `txt` 和「纯文本引文」。
- 多条文献之间以空行分隔；`{index}` 从 1 开始，`{count}` 为总条数。
- `in_text_template` 可选，决定 Word 联动时插入的文内引文，例如 `({first_author}, {year})`；含 `{index}` 视为数字编号制，省略时回落到 `({first_author}, {year})`。
- 缺失字段会替换为空，并自动清理多余的空括号与重复标点。

可用占位符：

| 类别 | 占位符 |
| --- | --- |
| 序号 | `{index}`、`{count}` |
| 作者 | `{authors}`（APA 风格）、`{authors_full}`、`{authors_last_first}`、`{first_author}` |
| 基本字段 | `{title}`、`{year}`、`{venue}`、`{type}`、`{keywords}`、`{abstract}`、`{notes}` |
| 出版信息 | `{volume}`、`{issue}`、`{pages}`、`{publisher}`、`{place}`、`{edition}`、`{series}`、`{series_number}`、`{journal_abbreviation}` |
| 标识符 | `{doi}`、`{doi_url}`、`{url}`、`{issn}`、`{isbn}`、`{language}` |

`in_text_template` 另可使用 `{first_author}`、`{authors}`、`{year}`、`{index}`、`{title}`。

### 数据目录

```
MyScholarLibrary/
├─ config.json                 # 库名、附件目录、默认引文格式等配置
├─ citation_styles.json        # 自定义引文格式模板（按需创建）
├─ items/<item_id>.json        # 单篇文献
├─ groups/<group_id>.json      # 自定义分组
├─ subjects/<subject_id>.json  # 学科分类
├─ storage/<item_id>/          # 托管附件
├─ indexes/tags.sqlite         # 标签反查索引
└─ .cache/
   ├─ search_index.sqlite      # FTS5 全文索引
   └─ extracted_text/<item_id>.md  # PDF 抽取文本
```

所有 JSON 采用临时文件 + 原子替换写入；`.cache/` 与 `indexes/` 可随时删除并重建。外部修改 `items/`、`groups/`、`subjects/` 下的文件后，界面会自动刷新。

文献库固定为启动工作目录下的 `MyScholarLibrary/`，界面中只能修改附件存储目录。通过开始菜单或双击 `ScholarFS.exe` 启动时，该目录即程序所在目录；从其他工作目录启动会生成新的文献库。

## 浏览器插件（索栈 ScholarFS Connector）

插件用于在论文页面直接保存文献，由以下部分组成：

| 文件 | 作用 |
| --- | --- |
| `extension/` | Chrome / Edge 扩展（Manifest V3，扩展 ID `chklkgegddlaikppalekhjgcjnhifbej`） |
| `scholarfs-connector.exe` | Native Messaging 主机，转发扩展与桌面端之间的消息 |
| `native-host.json` | Native Messaging 清单，注册到当前用户的 Chrome / Edge 配置 |
| `Register-Connector.ps1` | 便携版或独立插件包的注册脚本 |

插件与桌面端通过本机套接字通信，不开放网络端口；`native-host.json` 只授权上述扩展 ID。

### 安装插件

1. 安装或解压索栈。
   - 安装版：Native Messaging 主机已自动注册。
   - 便携版 / 独立插件包：运行一次 `Register-Connector.ps1`。
2. 打开 `chrome://extensions` 或 `edge://extensions`，开启「开发者模式」。
3. 点击「加载已解压的扩展程序」，选择 `extension` 文件夹：
   - 安装版默认位于 `%LOCALAPPDATA%\Programs\ScholarFS\extension`，也可从开始菜单的索栈 ScholarFS Connector 快捷方式打开。
   - 便携版或独立插件包位于解压目录的 `extension`。
4. 加载完成后扩展图标会出现在浏览器工具栏；启动索栈即可使用。

当前通过开发者模式加载（未提供应用商店安装包）。移动便携版或独立插件包目录后，若无法连接，重新运行 `Register-Connector.ps1` 即可。

### 使用插件保存文献

1. 在浏览器中打开论文详情页（出版社页面、`doi.org`、`arxiv.org` 或 PDF 页面）。
2. 点击工具栏中的索栈图标。插件会读取页面的 DOI / arXiv 元数据：
   - 识别到唯一编号时自动预览。
   - 识别到多个编号时，从输入框下拉列表中选择。
   - 未识别到时可手动粘贴 DOI、arXiv 编号或链接。
3. 核对标题、作者、期刊与年份，选择保存位置（文献库或某个分组）。
4. 点击「保存到文献库」。桌面端会执行查重与合并，并给出「已保存」或「文献已存在，已合并」的结果。

插件只读取当前标签页的论文元数据，不传输网页正文、Cookie 或 PDF；元数据查询由桌面端发往 Crossref 或 arXiv。同一用户同时打开多个索栈实例时，只有最先启动的实例接收浏览器导入，保存前请核对弹窗中显示的库名。

### 卸载插件

1. 在扩展管理页面移除索栈 ScholarFS Connector。
2. 安装版卸载时会自动删除注册表项；便携版可手动删除：

```powershell
Remove-Item 'HKCU:\Software\Google\Chrome\NativeMessagingHosts\org.scholarfs.connector' -Recurse -Force
Remove-Item 'HKCU:\Software\Microsoft\Edge\NativeMessagingHosts\org.scholarfs.connector' -Recurse -Force
```

### 常见问题

| 现象 | 处理 |
| --- | --- |
| 提示「请确认已安装并启动新版索栈」 | 先启动桌面端；便携版移动目录后重新运行 `Register-Connector.ps1` |
| 提示「已有索栈实例接收浏览器导入」 | 关闭其他索栈实例，只保留一个 |
| 未能识别论文编号 | 手动粘贴 DOI、arXiv 编号或文章链接后点击「预览」 |
| 保存后找不到条目 | 查看弹窗显示的库名，确认文献库与当前打开的索栈一致 |
| 插件列表中没有图标 | 确认已在扩展管理页启用，并将扩展固定到工具栏 |

## 开发

```
crates/
├─ core/   # 数据模型、JSON 存储、索引、文件监听、导入与查重、浏览器通信
└─ app/    # GPUI 三栏界面与交互
browser/
├─ extension/              # Chrome / Edge 扩展
├─ native-host.json        # Native Messaging 清单
├─ Register-Connector.ps1  # 当前用户注册脚本
└─ identify.test.mjs       # 扩展编号识别单元测试
scripts/
├─ package-windows.ps1     # 桌面端 + 插件打包
├─ package-browser.ps1     # 插件独立打包
├─ release.ps1             # 发布校验、打包、校验和与标签
└─ installer/ScholarFS.iss # Inno Setup 安装脚本
```

常用命令：

```powershell
cargo check --workspace
cargo test --workspace
node --test browser/identify.test.mjs
pwsh ./scripts/package-windows.ps1
pwsh ./scripts/package-browser.ps1
pwsh ./scripts/release.ps1 -NoTag
```

更详细的设计说明见 [docs/软件设计方案.md](docs/软件设计方案.md)。
