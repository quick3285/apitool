# agents.md — apitool 项目理解

> 给后续接手本项目的 agent 快速建立上下文。设计细节以 `apitool-design.md` 为准；本文件只记录理解、约定和已确认决策。

## 项目定位

- `apitool` 是 Rust 实现的单文件终端 API 测试工具，放进 PATH 即可用。
- 启动后进入交互式 shell，像浏览文件系统一样 `ls` / `cd` / `run` API；每个 API 一个 YAML 文件，子目录即分组。
- 第一版只实现普通 HTTP；配置预留 `type` 字段，架构预留 `RequestExecutor` trait，供后续 WebSocket / SSE 扩展。
- 当前仓库状态：**第一版已实现**（Rust，见 `src/`），`cargo build` / `cargo test`（12 个单元测试）均通过；设计文档为本文件与实现的权威依据。
- 构建：`cargo build --release`；用法见 `README.md`。示例项目在 `examples/demo/`，配套 mock 服务 `examples/mock_server.py`，`test.sh` 可一键跑完所有示例。

## 配置与目录约定

- 项目根目录：
  - `conf.yaml`：全局配置（默认 headers、超时、loglevel），值可被 `{{ conf.<点路径> }}` 引用，自身也支持 `{{ env.XXX }}`。
  - `xxx.env`：环境文件（如 `dev.env`），文件名主干即环境名，纯用户自定义变量、不预设变量名；启动扫描并让用户选择，`--env` 可跳过选择；没有则跳过。
  - 子目录：API 分组，可嵌套；每个 `.yaml` 描述一个 API，文件名（去后缀）即显示名。
- `url` 必须是完整地址（含 scheme 和 host），工具不做 base_url 拼接。
- TLS：第一版默认信任所有证书（`danger_accept_invalid_certs(true)`），不做证书校验配置。

## 表达式与取值规则

- 插值统一 `{{ ... }}`，四个命名空间：`env` / `vars` / `conf` / `steps`。
- 公式统一 `$(函数名, 参数...)`：第一版支持 `json` / `form` / `regex` / `shell`。
- 响应 body 只缓存**原始文本**，解析方式由配置里的公式显式声明，工具不自动探测、不缓存解析结果。
- 变量值以 `$(` 开头时，在**被引用时**再求值一次（只一层），支持 `or` 短路；不在环境加载阶段预先求值。
- `or` 链的"有值"判定：null / 路径缺失 / 空字符串 / 纯空白算空；`0` / `false` / `[]` / `{}` **算有值**（近似 JS `??`）。
- `assert` 条件里的真值判定另按 JS 风格：`0` / `false` 为假，`[]` / `{}` 为真。前者回答"有没有给值"，后者回答"条件成不成立"，不要混用。
- `headers` / `query` 多候选模式一致：可用数组（按声明顺序取第一个有值的，短路），也可用 `or` 串联，两者等价；全部为空则该 header / 参数不发送。
- `query` 数组不再表示重复参数，而是和 `headers` 一样用于多候选；候选回退也可用 `{{ }}` / `$(...)` 加 `or` 公式。

## 执行模型

- 流程：解析 CLI（项目目录必填，未传直接报错）→ 加载 conf.yaml → 选环境 → 进入 shell → 用户选 API → 展开变量并合并默认头 → 执行 `pre` 依赖链 → 发 HTTP → `capture` → `assert` → 分级输出。
- `pre` 前置调用：
  - 必须在当前 API 请求前执行成功，失败则整个执行直接失败。
  - 与当前 API 一视同仁：自身的 `assert` 和 `capture` 都执行，`capture` 结果写入 `vars`。
  - 按声明顺序依次执行，`call` 可重复、同一 API 可多次执行，**不按 API 路径去重**；`as` 是当前 API 内的局部 `steps.<as>` 别名，绑定到那一次前置请求的响应（对当前 API 来说就是它前面那次请求的结果），且在当前 API 内必须唯一、重名直接报错。
  - 循环依赖（A → B → A）直接报错。
- `assert`：**只保留 list 条件表达式**，支持 `== != > >= < <= ! && || ()`；未配置时默认 `status == 200`。list 项必须用单引号包裹。
- 输出分级 `quiet` / `normal` / `debug`（默认 `normal`，`verbose` 已彻底移除），用 FAIL / WARN / DEBUG 彩色前缀区分（WARN 预留）；FAIL 明细在 normal/debug 不受 loglevel 抑制，quiet 下不单列、结果内联在请求行。`quiet` 每条请求只输出一行 `METHOD url PASS|FAIL`（`METHOD url` 橘色，PASS 绿 / FAIL 红，成功失败都在同一行展示结果，不列断言明细），`normal` 输出完整请求/响应段，`debug` 额外输出 `response.time` 与 `response.capture`。

## Shell 命令

- `ls`、`cd <目录>`、`cd ..` / `back`、`cd /`、`pwd`、`run <api>`、`show <api>`、`curl <api>`、`env`、`help`、`exit` / `quit`。`cd` / `run` / `show` / `curl` 都支持多级路径、`.` / `..` 与前导 `/`（相对项目根），`..` 不会越出项目根。
- `show <api>`：打印展开后的请求段（请求行 + headers / body 列表，与 `run` 的请求段同格式），不发送请求。
- `curl <api>`：打印格式化、可直接复制的 curl 请求，只打印不发送；输出展开后的真实值、不做脱敏（注意终端历史）。
- `env`：原样显示当前环境变量，不脱敏。
- 支持 Tab 补全（命令、目录、API 名），路径按级补全：输入 `cd user/<TAB>` 列出 `user/` 下的子目录，`run user/<TAB>` 列出该目录下的 API，每一级都可继续补全；`..` 与前导 `/` 同样可补全。↑↓ 历史只保存在内存，不写文件；直接输入文件名等价 `run <api>`。
- `run` 失败不退出 shell，仍停在当前目录；失败结果按 loglevel 呈现（normal/debug 为 FAIL 明细行，quiet 为请求行内联 FAIL）；非交互模式退出码非 0。

## 已确认决策（设计文档第 14 节）

1. API `headers` 同名时**整体覆盖** `conf.yaml` 的 `request.headers`，不逐项合并。
2. `show` 只输出结构化请求段（请求行 + headers / body 列表，与 `run` 的请求段同格式）；新增 `curl` 命令输出可复制的 curl 请求。`run` 在**请求发起前先打印请求段并 flush**，响应回来后再单独打印响应段（`response.headers(N):` / `response.body(N):`，前置一个空行分隔）；`headers(N)` / `body(N)` 的 N 是条数 / 字节长度，请求段与响应段都带；列表项 ` - 内容`，`-` 前留一格；请求与响应共用同一格式；`response.time: <毫秒>ms`（在 response.headers 之前）与 `response.capture(N):` 列表（N 为变量个数，在 response.body 之后，格式 ` - 变量名: 值`）都仅在 debug 显示；日志级别只有 `quiet` / `normal` / `debug`（默认 `normal`，`verbose` 已移除），`quiet` 每条请求只输出一行 `METHOD url PASS|FAIL`（`METHOD url` 橘色，PASS 绿 / FAIL 红），成功失败都在同一行展示结果、不列断言明细、不展示请求/响应内容；normal/debug 成功不输出 PASS 行，失败输出 FAIL 明细行。终端着色：请求行 `METHOD url` 橘色；所有标题（`headers`/`body`/`response.*`）浅灰；所有 `-` 与内容（请求参数、响应 header/body、capture 内容）白色。`output.rs` 的 `light()`/`orange()`/`white()` 处理，管道/`NO_COLOR` 下自动关闭。
3. `or` 链有值判定保持草案 B（近似 `??`），与断言真值判定分开。
4. `assert` 只保留 list 条件表达式，移除 map 等值写法。
5. `headers` / `query` 多候选模式一致：数组候选与 `or` 候选链都支持；`query` 数组不再表示重复参数。
6. `env` 不脱敏；交互 shell 中 `run` 失败不退出；项目目录必须显式指定，未传直接报错，`--env` 指定的环境不存在则报错。

## 代码结构（已实现）

```
src/
├── main.rs       clap CLI、环境选择、非交互 --run、退出码
├── config.rs     conf.yaml / xxx.env / API YAML 解析、路径解析、目录列举
├── expr.rs       {{ }} 插值、$(json/form/regex/shell) 公式、or 链、路径访问、has_value/truthy
├── extract.rs    capture 解析、assert 条件表达式 lexer + 递归下降 + 短路求值
├── executor.rs   RequestExecutor trait + HttpExecutor、pre 递归与循环检测、请求构建、show/curl
├── shell.rs      rustyline 交互 shell、命令分发、多级路径解析（resolve_dir）、逐级 Tab 补全（含 3 个单元测试）
├── output.rs     quiet/normal/debug 分级与彩色前缀（light/orange/white + format_section/format_quiet_result）
└── tests.rs      表达式与断言引擎单元测试（9 个）
```
`tests.rs` 9 个 + `shell.rs` 3 个 = 共 12 个单元测试。

## 示例项目（examples/demo）

```text
examples/demo/
├── conf.yaml          全局配置（loglevel / 超时 / 默认头 / 自定义字段）
├── dev.env            环境文件，主干名 dev 即环境名
├── health.yaml        默认断言 status == 200（最简单的 API）
├── auth/login.yaml    {{ }} 插值、$(shell)/$(json) 公式、capture、assert
├── user/list.yaml     pre 前置调用、steps.<as> 跨 API 引用、数组多候选
├── user/fail.yaml     故意失败，用于观察 FAIL 输出
└── order/create.yaml  非 200 成功断言（201）、raw body
```

`examples/mock_server.py` 监听 `127.0.0.1:18765`；`./test.sh` 会启动服务、跑完全部示例并自动关闭服务。

实现中做的补充决定（设计未明确规定处）：
- 额外提供 `--run <api>` 非交互选项，直接执行单个 API 并返回退出码（设计只写了"非交互模式退出码非 0"，未定义入口）。
- `show` / `curl` 展示的是**展开后的请求**，不执行 `pre`，因此 `steps.<as>` 引用在展示中为空（真实 `run` 时正常执行 pre）。
- headers/query 数组候选、conf 默认头合并、query 同名覆盖行为均按设计文档。

## 协作约定

- 用户要求：生成的 md 文件**直接放在项目根目录**，不要上传到云端 / 资料库。
- 设计有变动时，先确认再改 `apitool-design.md`，并同步更新本文件。
