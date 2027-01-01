# Linklink 0.4.13-codex-dreaming.1 · Windows x64 预览

本包由 Augustine-C/linklink 的独立分支 test/codex-dreaming-preview 构建。共同基线 d5a8476，Codex ac3d7b4，Dreaming V2 f30125d。仅用于测试，不属于上游稳定版。

在个人 Fork 的 Build & Release 运行页下载 linklink-windows-x64，解压后在 PowerShell 运行以下命令。需要登录 GitHub 才能下载 Actions 产物。

~~~powershell
$exe = "linklink-v0.4.13-codex-dreaming.1.exe"
$expected = ((Get-Content SHA256SUMS.txt -Raw) -split '\s+')[0]
if ((Get-FileHash $exe -Algorithm SHA256).Hash -ne $expected) { throw "SHA256 mismatch" }
& ".\$exe"
~~~

请使用 Windows x64 和 WebView2。默认数据目录为用户目录下的 .linklink-codex-dreaming-preview，端口 13320。启动前检查并清除指向日常库、端口或模型的 LINKLINK_* 环境覆盖。请勿把预览版指向正式数据库，也不要运行 install、替换已安装的插件或手动更新。关闭窗口后可从预览版托盘退出。删除预览包不会删除数据。

在「导入历史」勾选 Codex，可选择单独的测试目录。分叉会话只读取父记录边界之前的前缀。缺少父文件时标题显示 [partial]。导入会触发原有提取队列，已配置的模型可收到脱敏内容。请先用合成数据试用。脱敏无法覆盖所有凭据。

在非演示模式打开「记忆整理」并选「立即整理」。Dreaming 的记忆归纳和按项目发送问答均默认关闭，既有提取与向量功能独立生效。临时问答可在历史 MCP 中用 quality=all 查看。隐藏记忆可手动恢复。详见 DREAMING.md。

## 预览限制

- 已知 REM 在模型返回合法空对象 {} 时可能对相同输入重复请求三次，可能消耗模型额度。图谱更新的增量处理仍不充分，大库刷新可能较慢。本次保留原实现。
- Codex 只读取本地未压缩 rollout JSONL。扫描重读文件后增量更新数据库，大型历史可能占用较多内存。
- 云端测试使用合成历史和回环模拟模型。没有在用户 Windows、macOS、真实数据或真实外部模型上运行。
