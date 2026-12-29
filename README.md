# apitool

声明式 YAML 驱动的终端 API 测试工具（Rust，单文件二进制）。设计细节见 [`apitool-design.md`](apitool-design.md)，项目理解与约定见 [`agents.md`](agents.md)。

- 交互式 shell 像浏览文件系统一样导航并执行 API，支持多级路径与逐级 Tab 补全
- 变量插值 `{{ }}`、公式 `$(json|form|regex|shell, ...)`、`or` 候选链
- `pre` 前置调用、`capture` 提取、`assert` 条件表达式
- 三级日志（`quiet` / `normal` / `debug`），quiet 适合脚本集成

## 构建

```bash
cargo build --release     # 产物：target/release/apitool
cargo test                # 12 个单元测试
./test.sh                 # 启动 mock 服务并跑完所有示例
```

## 项目目录

```text
my-api-project/
├── conf.yaml          # 全局配置：默认头、超时、loglevel、自定义字段（可选）
├── dev.env            # 环境文件：文件名主干即环境名
├── prod.env
├── auth/login.yaml    # 一个 YAML = 一个 API，子目录即分组
└── user/list.yaml
```

环境文件命名为 `xxx.env`（如 `dev.env` → 环境名 `dev`），内容是纯 `key=value` 变量；变量值以 `$(` 开头时视为公式，在被引用时才求值。工具不预设变量名。

## 使用

```bash
apitool ./my-api-project                    # 交互式 shell，启动时选择环境
apitool ./my-api-project --env dev          # 跳过环境选择
apitool ./my-api-project --env dev --loglevel debug
apitool ./my-api-project --env dev --run auth/login    # 非交互执行单个 API
```

项目目录必须显式指定，省略会直接报错退出。非交互模式下退出码 0 表示成功、1 表示失败。

进入 shell 后：

| 命令 | 说明 |
| --- | --- |
| `ls` / `pwd` | 列出当前目录 / 显示当前虚拟路径 |
| `cd <目录>` / `back` / `cd ..` / `cd /` | 导航，支持多级路径、`..` 与 `/`（相对项目根） |
| `run <api>` 或直接输入 API 名 | 执行 API，支持多级路径（如 `run user/list`） |
| `show <api>` | 打印展开后的请求段，不发送 |
| `curl <api>` | 打印可复制的 curl 命令，不发送 |
| `env` | 显示当前环境变量（不脱敏） |
| `help` / `exit` | 帮助 / 退出 |

Tab 可逐级补全：`cd user/<TAB>` 列出 `user/` 下的子目录，`run user/<TAB>` 列出该目录下的 API。↑↓ 历史只保存在内存中。

## 输出

`normal`（默认）在请求发起前打印请求段，响应回来后打印响应段：

```text
POST http://127.0.0.1:18765/v1/auth/login
headers(4):
 - Content-Type: application/json
 - X-Tenant: demo-app
body(52):
 - {"username":"dev_user","password":"pass_from_vault"}

response.headers(5):
 - content-type: application/json
response.body(90):
 - {"code":0,"msg":"login ok","data":{"token":"TOKEN_FROM_SERVER"}}
```

`debug` 额外输出 `response.time`（响应头之前）与 `response.capture(N)`（响应体之后）。`quiet` 每条请求只输出一行，URL 橘色、结果 `PASS` 绿色 / `FAIL` 红色：

```text
POST http://127.0.0.1:18765/v1/auth/login PASS
GET http://127.0.0.1:18765/v1/health FAIL
```

## 示例

`examples/demo/` 是完整示例项目，`examples/mock_server.py` 监听 `127.0.0.1:18765`：

```text
examples/demo/
├── conf.yaml          全局配置
├── dev.env            环境文件
├── health.yaml        默认断言 status == 200
├── auth/login.yaml    插值、公式、capture、assert
├── user/list.yaml     pre、跨 API 引用、多候选
├── user/fail.yaml     故意失败，观察 FAIL 输出
└── order/create.yaml  非 200 成功断言（201）、raw body
```

手动运行：

```bash
python3 examples/mock_server.py &                  # 后台启动 mock 服务
cargo run -- examples/demo --env dev --run auth/login
cargo run -- examples/demo --env dev --run user/list
cargo run -- examples/demo --env dev --run order/create
cargo run -- examples/demo --env dev --run user/fail --loglevel quiet
```

也可直接 `./test.sh`，它会自动启动/关闭 mock 服务并跑完上述全部 API。

## 当前实现范围

- 第一版只实现普通 HTTP（`type` 默认 `http`），WebSocket / SSE 仅预留 `RequestExecutor` trait 扩展点。
- 默认信任所有 TLS 证书（`danger_accept_invalid_certs(true)`），适配内网站点。
- 响应 body 只缓存原文，解析方式由配置里的 `$(json|form|regex, ...)` 显式声明，不自动探测。
