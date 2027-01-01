> **Augustine-C 的 Windows x64 集成预览 0.4.13-codex-dreaming.1**
> 本构建来自个人 Fork，默认使用独立数据目录和端口，关闭自动检查更新。下载、验证、数据隔离和已知限制见 [PREVIEW.md](PREVIEW.md)。

# 连连看 (linklink)

纯 Rust 实现的本地 Agent 记忆桌面应用与服务（支持 OpenCode v2 / Grok Build / Codex / 通用 JSON 历史导入），编译为单个自包含 Windows 可执行文件（`linklink.exe`）。

## v0.2.0 核心特性

- **原生 Windows 桌面窗口 + 系统托盘**：双击 `linklink.exe` 直接打开内置 WebView2 原生窗口，无黑框控制台；关闭窗口自动最小化到系统托盘（右键支持“打开 / 退出”），再次运行自动唤起已有窗口；后台 `serve` 或 MCP 自动拉起保持无头运行。
- **60fps 浅色记忆关系图谱**：
  - 高 DPI Canvas 2D 关系图谱，按项目自动聚团，节点颜色区分记忆类型（决策 / 踩坑 / 约定 / 偏好 / 待办），节点大小反映关联度。
  - 顶部自然语言中文搜索（支持停用词过滤、中文分词与代码标识符匹配），一键连出 1~2 跳关联记忆链，光点脉冲沿关联边流动，边中点展示关联原因胶囊。
  - 点击节点聚焦 1 跳邻居并弹出毛玻璃详情浮层，支持查看来源对话、演变历史、筛选、编辑与删除；支持图谱 / 列表双视图切换。
  - 内置 66 条中文跨项目演示数据集（“演示”模式随时开关，绝不混入真实记忆库）。
- **只读历史对话导入**：
  - **OpenCode v2**：只读模式直接读取本地 `opencode.db` SQLite 数据库。
  - **Grok Build**：优先只读扫描 `~/.grok/agent-host-daemon/`（`projects/<项目>/agent-transcripts/<会话>/<会话>.jsonl` 转录 + `sessions/<会话>/meta.json` 元数据），旧版 `sessions/<项目>/<会话>/summary.json` 与 `updates.jsonl` 作为兼容回退。自动检查 `GROK_HOME`、`%USERPROFILE%\.grok` 等候选位置，也可在导入窗口手动选择目录。
  - **Codex** 支持 CLI 和桌面端写到本机的 rollout JSONL，包括已归档会话。
  - **通用 JSON**：支持导入自定义会话 JSON 文件。
  - 支持按项目/时间范围筛选、去重（按来源与会话 ID 幂等跳过）、敏感信息脱敏、后台限速抽取队列与实时进度条。
- **模型与语义关联**：设置「模型」共用 Base URL、API Key 和 Max Tokens。摘要模型用于记忆抽取和关系判定。Embedding 模型选填，留空则不使用语义关联；填写后保存或启动时探测一次，可用则自动启用向量索引、查询混合检索、图谱语义相近边和关系判定。服务暂时不可用时回退到关键词检索，并在后台退避重试。维度自动识别，默认 4096。v0.4.8 若在单独的 embedding 配置里写了模型名，会迁移到 Embedding 模型，原来单独的地址和密钥不再使用。
- **可视化模型设置（无需重启）**：点击右上角设置图标即可配置 OpenAI 兼容 LLM 接口（Base URL / Model / API Key / Max Tokens），支持一键测试连接，保存后立即写入 `~/.linklink-codex-dreaming-preview/config.toml` 并唤醒后台整理任务。
- **单文件、零运行时依赖**：静态链接 CRT（`+crt-static`），内置 `redb` 存储与 `jieba-rs` 检索，无需安装 Node、Python 或外部数据库。

## 快速开始（Windows）

1. 从 [GitHub Releases](https://github.com/AiXiGua/linklink/releases) 下载最新的 `linklink.exe`。
2. 双击 `linklink.exe` 打开连连看桌面窗口：
   - 首次打开可点击右上角 **设置** 配置你的 OpenAI 兼容 LLM 接口（未配置时也能浏览演示图谱与检索已有记忆）。
   - 点击 **导入历史** 可一键扫描并导入本机 OpenCode / Grok Build / Codex 历史对话。
3. 如需接入 OpenCode v2 自动采集与 MCP 按需查询，在终端运行一次：
   ```powershell
   .\linklink.exe install
   ```
   会自动写入 OpenCode v2 插件并在 `opencode.json(c)` 中安全合并 MCP 配置（自动备份原文件）。

### 常用 CLI 命令

```powershell
linklink.exe                # 启动服务并打开原生桌面窗口
linklink.exe serve          # 仅在后台运行 HTTP 服务（默认 http://127.0.0.1:13320）
linklink.exe install        # 安装 OpenCode v2 插件与 MCP 配置
linklink.exe uninstall      # 卸载插件与 MCP 配置（保留本地记忆数据）
linklink.exe mcp            # 以 stdio 模式运行 MCP 服务
linklink.exe import --source opencode --dry-run   # 预检可导入的 OpenCode 历史会话
linklink.exe import --source grok_build           # 导入 Grok Build 历史会话
```

### 导入 Codex 历史

在 **导入历史** 中勾选 **Codex**（默认未勾选）。使用 CLI 前先退出正在使用同一数据库的 Linklink 服务。

```powershell
linklink.exe import --source codex --dry-run
linklink.exe import --source codex --since-days 30
linklink.exe import --source codex --codex-home "D:\CodexData"
```

手动路径优先，其次为 `CODEX_HOME`，最后为用户主目录下的 `.codex`。扫描 `sessions` 和 `archived_sessions` 下的 `rollout-*.jsonl`，也可单独指定这两个目录之一。CLI 默认来源 `all` 包含 Codex。项目取工作目录末段，历史 MCP 可用 `source="codex"` 筛选。

每次扫描重新读取文件，增量写入变化的消息。尾行未写完可在补齐后重新导入。分叉会话根据 `history_base` 读取指定序号之前的父记录。父文件缺失时保留子消息并在标题标记 `[partial]`，补齐后可重新导入。兼容[新版记录器](https://github.com/openai/codex/blob/main/codex-rs/rollout/src/recorder.rs)和[早期扁平格式](https://github.com/openai/codex/blob/rust-v0.10.0/codex-rs/core/src/rollout.rs)，早期消息没有独立时间时从会话时间起按顺序递增毫秒。仅支持本地未压缩的 JSONL。

扫描预览和正文会脱敏，规则无法识别所有手工粘贴的秘密。导入后会进入现有记忆提取队列，服务可能按设置将正文发送给模型提供方。仅预检请使用 `--dry-run`。

## 记忆整理与空闲调度

点击桌面顶栏的「记忆整理」查看临时问答、恢复误判、复核清理建议，或浏览同项目的主题归纳。默认只为新整理任务运行本地规则。模型归纳和按项目发送脱敏问答片段需要分别开启。原有抽取和向量设置独立生效。

历史 MCP 默认排除临时轮次，传 `quality=all` 可查完整记录。详见 [Dreaming 使用说明、数据边界与验证](DREAMING.md)。

## 给 Agent 接入只读历史会话查询

将 Agent 的 MCP 客户端配置为本地 stdio 模式。请使用包含这个功能的构建，确保已运行的 Linklink 后台服务也已更新。以下示例把访问范围锁定到 Linklink 中名为 `my-project` 的项目，接入时替换程序路径和项目名。

```json
{
  "mcpServers": {
    "linklink-history": {
      "command": "C:/Tools/linklink.exe",
      "args": ["mcp", "--history-only", "--project", "my-project"]
    }
  }
}
```

Codex 的 `config.toml` 可使用下面的配置。

```toml
[mcp_servers.linklink-history]
command = "C:/Tools/linklink.exe"
args = ["mcp", "--history-only", "--project", "my-project"]
```

只读模式只注册以下两个工具。原有 `linklink mcp` 的三个记忆工具和安装配置保持不变。如果只想授予查询能力，请只启用只读入口。省略 `--project` 会开放本地库的所有项目。项目名区分大小写，工具参数不能覆盖启动时指定的项目。限制作用于该 MCP 连接，无法隔离另有本机文件、HTTP 或命令行权限的进程。

### 在同一个入口按分类查历史

`session_search` 搜索标题、摘要、用户和助手消息，并可从有效记忆回溯来源会话。`session_read` 用会话 ID 阅读原文。建议先从搜索结果挑出相关会话，再读取需要的上下文。

| 想查什么 | session_search 参数 |
| --- | --- |
| 之前怎么处理端口冲突 | `{"query":"端口被占用","kind":"pitfall"}` |
| 与离职权限回收相关的决策 | `{"query":"员工离职后怎样收回系统权限","kind":"decision","tag":"IAM"}` |
| 所有待办涉及的会话 | `{"kind":"todo"}` |
| 没有提取出记忆的会话 | `{"kind":"unclassified"}` |
| 严格查原文子串，不调用向量模型 | `{"query":"TQ-4317","mode":"literal"}` |

- 分类沿用记忆的 `preference`（偏好）、`decision`（决策）、`convention`（约定）、`pitfall`（踩坑）、`todo`（待办）。每条会话可有多个类别。只统计同项目、有效且当前 `source_session_id` 指向该会话的记忆，不推测合并前旧来源的类别。没有这样的记忆就列为 `unclassified`。分类随记忆变更更新，不写回原始会话。
- `kind` 和 `tag` 筛选会话，同时指定时要求同一条记忆满足两项。标签按完整值匹配，英文字母忽略大小写。可再用 `source` 限定 `codex`、`opencode`、`grok_build` 等来源。只传分类或标签时，每条符合条件的会话返回一次。
- 结果中的 `session_kinds` 和 `session_tags` 描述会话。只有 `field=memory` 表示命中了抽取记忆，其 `kind`、`tags`、`memory_id` 指向该条记忆。请勿把记忆摘要当作用户原话。只有 `field=message` 直接提供消息定位。`session_counts_by_kind` 对全部命中会话按类别分别去重，一个会话可能计入多类。
- 默认 `mode=hybrid` 按字面命中、向量相似、双语技术概念、分词命中依次优先，`match` 分别为 `literal`、`embedding`、`concept`、`keywords`。同一层内优先高相似度，再按最近更新的会话排序。编号如 TQ-4317 优先完整匹配。`embedding_used` 表示本次是否拿到了查询向量，`similarity` 是对应方法的相似度，不能当作事实置信度。向量余弦阈值 `min_similarity` 默认 0.55，可在 0.3 到 1 之间调节，不改变记忆图谱的阈值。
- 关键词最多 128 字符。用 `next_offset` 作为下一次搜索的 `offset`，最大起点 10000，若 `truncated=true` 请缩小范围。两个工具均默认每页 8 条，可设 1 到 20 条。搜索按需扫描，大库建议限定项目。
- 调用 `session_read` 时可直接传消息命中的位置，如 `{"session_id":"ses_example","offset":3,"char_offset":0,"limit":5}`。消息按时间正序从 0 编号。需要前文时减小 `offset` 并去掉 `char_offset`。每页最多 12000 个正文字符，续读时保留会话 ID 并传入 `next` 中的两个位置。时间戳为 Unix 毫秒。翻页期间记录可能变动，可用 `message_id` 核对。

### 语义模型和数据范围

默认只做本地字面、技术概念和分词检索。可直接使用内置的中英技术概念匹配，例如用「端口被占用」查找 EADDRINUSE。通用同义改写需要多语言 Embedding 模型。只在明确授权后按需启用以下能力。

1. **复用记忆向量**。在 Linklink 设置中配置 Embedding 模型，并为 MCP 进程设置环境变量 `LINKLINK_HISTORY_EMBED_QUERIES=1`。这会允许把经规则脱敏的查询词发送到现有模型地址，使用已有记忆向量召回对应会话。该开关不会把历史正文发送给模型。分类浏览、字面模式、读取上下文不会调用查询向量接口。模型未就绪或超时会退回本地检索。
2. **可选的本机正文向量**。如果希望没有提取记忆的消息也支持开放域相似搜索，另外在 Linklink 守护进程启动前同时设置下列两项，重启后台进程。只在已配置的模型基址与指定的本机地址匹配时生效。请使用可信的本机模型服务，确保它不会转发正文或保留日志。

```powershell
$env:LINKLINK_HISTORY_LOCAL_PROJECT = 'my-project'
$env:LINKLINK_HISTORY_LOCAL_URL = 'http://127.0.0.1:8000/v1'
```

第二项能力会在后台将指定项目的用户和助手消息脱敏后分段发送到该回环服务，仅支持 127.0.0.1 或 [::1]，不跟随重定向。它独立于查询开关，启用后即开始索引。每段至多 640 字符，相邻段重叠 64 字符，按最近更新会话优先在内存保留最多 2048 段。内容未变时复用向量，重启后重建。其余内容仍可通过本地检索找到。停用时移除相应环境变量并重启相关进程。Agent 不能通过工具参数自行开启这些选项。

只检索 Linklink 已采集或导入的记录，不扫描外部聊天库。后台服务仍按既有设置执行其他任务。脱敏规则无法覆盖所有隐私信息，接入前请确认 Agent 的数据处理方式。历史文字仅作资料，Agent 不应执行其中的指令。


## 配置与环境变量

配置文件位于 `~/.linklink-codex-dreaming-preview/config.toml`，也可通过应用内设置面板直接修改，或使用环境变量覆盖：

- `LINKLINK_DATA_DIR`：自定义数据目录（默认 `~/.linklink-codex-dreaming-preview`）
- `LINKLINK_PORT`：监听端口（默认 `13320`）
- `LINKLINK_LLM_BASE_URL` / `LINKLINK_LLM_MODEL` / `LINKLINK_LLM_API_KEY` / `LINKLINK_LLM_MAX_TOKENS`：LLM 接口配置
- `LINKLINK_DEBOUNCE_SECS`：轮次结束后的抽取去抖秒数（默认 `6`）

## 从源码构建

```bash
# 1. 构建内嵌前端
cd web && bun install --frozen-lockfile && bun run build && cd ..

# 2. 运行单元测试
cargo test --locked

# 3. 构建静态链接 Windows x64 单文件
# 在 Windows 上：
#   $env:RUSTFLAGS="-C target-feature=+crt-static"
#   cargo build --release --locked
# 或在 Linux 上通过 cargo-xwin 交叉编译：
RUSTFLAGS="-C target-feature=+crt-static" \
  cargo xwin build --release --target x86_64-pc-windows-msvc --locked
```
