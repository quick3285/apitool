# apitool-design

# apitool 设计文档

> 版本：v0.2
> 日期：2026-12-10
> 状态：设计已确认，待实现

---

## 1. 概述

`apitool` 是一个用 Rust 实现的终端 API 测试工具，编译后为单文件二进制，放进系统 PATH 即可使用。

核心特性：

- 通过交互式 shell 像文件系统一样导航和选择 API
- 配置驱动，每个 API 一个 YAML 文件，子目录天然表示分组
- 纯声明式描述，支持前置接口调用、变量提取、断言
- 环境通过 `xxx.env` 文件管理，启动后先选择环境
- **第一版只实现普通 HTTP 请求**，架构上预留 WebSocket / SSE 等协议的扩展点（见第 13 节）

---

## 2. 项目结构

```text
my-api-project/
├── conf.yaml                # 全局配置：默认 headers、超时时间等
├── dev.env                  # 开发环境配置
├── test.env                 # 测试环境配置
├── prod.env                 # 生产环境配置
├── auth/
│   └── login.yaml           # 登录 API
├── user/
│   ├── list.yaml            # 用户列表
│   ├── detail.yaml          # 用户详情
│   └── update.yaml
└── order/
    └── create.yaml
```

规则：

- 根目录的 `conf.yaml` 是全局配置文件（详见第 3 节）
- 根目录下的 `xxx.env` 文件表示环境，文件名主干即环境名（如 `dev.env` → `dev`、`test.env` → `test`、`prod.env` → `prod`）
- 根目录下的子目录表示 API 分组，子目录可以嵌套
- 每个 `.yaml` 文件描述一个 API，文件名（去掉后缀）即 API 显示名称

---

## 3. 全局配置与环境文件

### 3.1 全局配置（`conf.yaml`）

根目录的 `conf.yaml` 存放**与具体环境无关的全局配置**，主要是默认请求头和超时时间：

```yaml
log:
  level: normal                              # quiet | normal | debug

request:
  timeout: 10s                               # 支持 10s、2m 等写法
  headers:                                   # 全局默认请求头
    User-Agent: apitool/0.1
    Accept: application/json
    Authorization: "Bearer {{ env.TOKEN }}"   # 支持变量插值
```

- `log.level`：默认输出级别，命令行 `--loglevel` 优先（见第 10 节）。
- `request.timeout`：全局默认请求超时时间。
- `request.headers`：全局默认请求头，会合并到每个 API 的请求中。
  - API 里 `headers` 中同名的头会**整体覆盖**这里的默认值（包括数组候选，不逐个合并）。
  - 值支持变量插值；值可以写成数组，按候选顺序取第一个有值的（见 4.3 节）；也可以用 `or` 候选链。
- **conf.yaml 的所有值都支持 `{{ env.XXX }}` 变量注入**，与 API 配置一致。
- **conf.yaml 里的值本身也可以作为变量被引用**：用 `{{ conf.<点路径> }}` 注入到 API 的任意位置，与 `env` / `vars` / `steps` 同为变量命名空间（见 5.1 节）。
- `conf.yaml` 是可选的；不存在时使用内置默认值（无默认头、超时 10s、log.level normal）。

### 3.2 环境文件（`xxx.env`）

环境文件是**纯粹的用户自定义变量集合**。工具不预设任何变量名，没有"必填/选填"的概念，也不从中读取任何内置配置项。变量的作用只有一个：通过占位符注入到请求里。

```dotenv
HOST=https://dev.example.com/v1
API_USER=dev_user
API_PASS=$(shell, "echo -n dev_pass_from_vault")
SECRET=dev_secret
TENANT_ID=dev-001
```

- 键值对都是用户自定义，命名完全自由。
- 变量值默认是普通字符串；**若以 `$(` 开头，则视为公式**，在被引用时求值（见 5.2 节）。
- 所有变量通过 `{{ env.<名字> }}` 注入到请求的任意位置（url、headers、query、body）。

### 3.3 环境选择

- 工具启动时扫描根目录下的 `xxx.env` 文件，列出让用户选择（只显示主干名，如 `dev`）。
- 环境文件是**可选的**：如果没有任何 `xxx.env` 文件，跳过选择，直接进入 shell。
- 每个环境文件自包含，彼此独立。

### 3.4 TLS 证书策略

**默认信任所有证书源**，以最大限度保证接口能直接调通（内网站点、自签证书、过期证书等场景都不拦截）。实现上 reqwest 使用 `danger_accept_invalid_certs(true)`。第一版不提供证书校验相关配置。

---

## 4. API 配置文件格式

> 本节描述的是第一版支持的**普通 HTTP 请求**。WebSocket、SSE 等其他协议作为扩展点预留，见第 13 节。配置结构已为多协议留好位置，后续新增协议不需要改动现有字段。

### 4.1 最小示例

```yaml
method: GET
url: '{{ env.HOST }}/users'
```

说明：

- `url` 必须是**完整可请求地址**（含 scheme 和 host），工具不做任何 base\_url 拼接。前面可以用占位符拼，如 `'{{ env.HOST }}/users'`；也可以整条写死，如 `https://api.example.com/users`。
- 不写 `assert` 时，默认断言 `status == 200`。

> 引号说明：**只有以 `{` 开头的值必须加引号**（YAML 把 `{` 当 flow mapping 起始），所以 `url: {{ env.HOST }}/users` 会解析失败。单引号和双引号都合法，推荐**单引号**——单引号内不做任何转义，`{{ }}`、`\d`、内部双引号都原样保留；双引号里 `\` 需要转义，容易踩坑。纯字面量（`url: https://api.example.com/users`）可以不加引号。

### 4.2 完整示例

```yaml
method: POST
url: '{{ env.HOST }}/auth/login'

headers:
  Content-Type: application/json
  X-Tenant: "{{ env.TENANT_ID }}"

query:
  page: 1
  size: 20

body:
  json:
    username: "{{ env.API_USER }}"
    password: "{{ env.API_PASS }}"
    sign: '$(shell, "openssl dgst -sha256 -hmac " + env.SECRET)'

pre:
  - call: "../common/init"
    as: init

capture:
  token: $(json, body).data.token
  reqId: header.X-Request-Id

assert:
  - 'status == 201'
  - 'header.Content-Type == "application/json"'
  - '$(json, body).code == 0'
```

### 4.3 字段说明

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `type` | string | 否 | 协议类型，默认 `http`；预留 websocket / sse（见第 13 节） |
| `method` | string | 是 | HTTP 方法：GET / POST / PUT / PATCH / DELETE 等 |
| `url` | string | 是 | 完整请求地址（`scheme://host/path`），支持变量插值，如 `'{{ env.HOST }}/users'`；工具不做任何拼接，缺 scheme 或 host 时报错 |
| `headers` | map | 否 | 请求头，值支持变量插值与 `or` 候选链；也可以写成数组，按候选顺序取第一个有值的（见下）；同名头整体覆盖 `conf.yaml` 的 `request.headers` |
| `query` | map | 否 | URL 查询参数，追加到 `url` 的查询串上（同名参数以 `query` 为准）；与 `headers` 一样支持数组候选（取第一个有值的）和 `or` 候选链，全部为空则不发送该参数 |
| `body` | map | 否 | 请求体，见 4.4 |
| `timeout` | string | 否 | 单个 API 的超时时间，覆盖 `conf.yaml` 的 `request.timeout` |
| `pre` | list | 否 | 前置调用，见第 6 节 |
| `capture` | map | 否 | 从响应中提取变量，见第 7 节 |
| `assert` | list | 否 | 断言规则：条件表达式列表，支持 `&&` / `\|\|` / `!` 与比较运算（见第 8 节） |

**`headers` / `query` 的多候选**

`headers` 与 `query` 采用同样的模式：多个候选可以用**数组**表达，按声明顺序取第一个有值的；也可以直接用 `or` 候选链，两者等价：

```yaml
headers:
  Content-Type: application/json
  Authorization:
    - 'Bearer {{ env.TOKEN_PRIMARY }}'
    - 'Bearer {{ env.TOKEN_FALLBACK }}'
    - 'Bearer {{ $(shell, "cat ~/.token") }}'
  X-Trace-Id: '{{ env.TRACE_ID }}'

query:
  page:
    - '{{ env.PAGE }}'
    - '1'
  size: '20'
```

等价的 `or` 写法：

```yaml
headers:
  Authorization: 'Bearer {{ env.TOKEN_PRIMARY or env.TOKEN_FALLBACK or $(shell, "cat ~/.token") }}'

query:
  page: '{{ env.PAGE or "1" }}'
  size: '20'
```

规则：

- 值是字符串 → 直接用（可含 `{{ }}`，也可写 `or` 链）。
- 值是数组 → 从左到右求值，**第一个"有值"的生效**，后面的不再求值（短路）。与 `or` 链等价，数组只是更好读。
- "有值"判定与 5.2.2 一致：`null`、路径缺失、空字符串、纯空白算空；`0`、`false`、`[]`、`{}` 算有值。
- **所有候选都为空（展开后为空字符串或纯空白）→ 该 header / query 参数不发送**，而不是发一个空值。这样能自然表达"有 token 才带 Authorization"、"有分页参数才带 page"。
- 数组里只允许字符串（含插值），不能再嵌套数组。
- header 名大小写不敏感，内部按小写归并；配置里若出现仅大小写不同的同名 header，按**后写的生效**，不报错。

### 4.4 请求体格式

支持三种：

```yaml
# JSON（自动设置 Content-Type: application/json）
body:
  json:
    key: value
    nested:
      foo: bar

# Form（自动设置 Content-Type: application/x-www-form-urlencoded）
body:
  form:
    username: admin
    password: "123"

# Raw（原始文本，Content-Type 由 headers 自己填）
headers:
  Content-Type: application/xml
body:
  raw: |
    <?xml version="1.0"?>
    <user><name>admin</name></user>
```

`raw` 说明：

- 工具**不自动设置** `Content-Type`，也不填默认值
- 需要 Content-Type 就在 `headers` 里自己写；不写就留空，原样发送
- 变量插值照常生效

---

## 5. 变量与表达式

### 5.1 变量插值

统一使用 `{{ ... }}` 语法。有四个变量命名空间，注入方式完全一致：

```yaml
{{ env.API_USER }}                              # 环境变量（来自 xxx.env）
{{ vars.token }}                                # capture 提取的变量
{{ conf.request.timeout }}                      # conf.yaml 里的值（按 YAML 点路径访问）
{{ $(json, steps.login.body).data.token }}      # 前置接口的响应字段（显式声明按 JSON 解析）
{{ $(json, steps.login.body).data.token or vars.token or "none" }}   # 多候选，第一个有值的胜出
```

| 命名空间 | 来源 | 示例 |
| --- | --- | --- |
| `env` | 选中的 `xxx.env` 文件 | `{{ env.API_USER }}` |
| `vars` | 当前执行链里 `capture` 提取的变量 | `{{ vars.token }}` |
| `conf` | `conf.yaml` 里的值 | `{{ conf.request.timeout }}` |
| `steps` | 前置接口的响应 | `{{ $(json, steps.login.body).data.token }}` |

`conf` 命名空间说明：

- `conf.yaml` 里的所有值都可以用 `{{ conf.<点路径> }}` 引用，路径按 YAML 结构访问，如 `{{ conf.log.level }}`、`{{ conf.request.headers.Accept }}`。
- 可以在 `conf.yaml` 里加任意自定义字段供引用，例如加 `my_var: foo`，即可用 `{{ conf.my_var }}`。
- conf 的值若含 `{{ }}` 占位符（如 `Authorization: "Bearer {{ env.TOKEN }}"`），引用时先展开其中的占位符。
- conf 的值若以 `$(` 开头，则视为公式，引用时再求值一次（见 5.2.1）。
- 未定义的路径报错：“配置项 conf.xxx 未定义”。

前置接口的 `body` 是**原始响应文本**，读取时必须用 `$(...)` 公式显式声明解析方式（见 5.2）。工具不自动判断响应类型。

### 5.2 公式与内置函数

所有求值都写成 `$(函数名, 参数...)` 形式。`$()` 是显式的“求值”标记，和普通字符串彻底区分开；函数名与参数用逗号分隔，结果可以继续接 `.路径` / `[索引]` 往下取值。**多个候选可以用 `or` 串联，取第一个有值的**（见 5.2.2）。

| 公式 | 说明 | 示例 |
| --- | --- | --- |
| `$(json, text)` | 把文本按 JSON 解析 | `$(json, steps.login.body).data.token` |
| `$(form, text)` | 把文本按 form-urlencoded 解析 | `$(form, steps.login.body).session_id` |
| `$(regex, text, pattern)` | 用正则匹配文本，取捕获组 | `$(regex, steps.login.body, "token=(\\w+)")` |
| `$(shell, cmd)` | 执行 shell 命令，取 stdout | `$(shell, "date +%s")` |

**响应读取**：`$(json, ...)` / `$(form, ...)` / `$(regex, ...)` 的第一个参数是原始文本（当前响应用 `body`，前置响应用 `steps.<as>.body`）。由配置**自行决定**按哪种格式解析，工具只缓存原文，不做自动探测。

**用在三处，语法一致**：

- 变量插值：`{{ $(json, steps.login.body).data.token }}`
- capture：`token: $(json, body).data.token`
- assert：`"$(json, body).code": 0`（key 含 `,` `()`，建议加引号）

`$(shell, ...)` 规则：

- 参数里的变量/公式会先展开（用 `+` 拼接字符串）
- 命令交给 `sh -c` 执行，取 stdout，去掉尾部换行
- 非 0 退出码或超过 5 秒视为错误
- 工作目录为项目根目录

**引号处理**：YAML 里优先用单引号 `'` 包裹整个含 `$(...)` 的值，函数参数用双引号 `"`；若命令本身需要单引号，改用 YAML 双引号包裹，并对内部双引号做 `\"` 转义。

#### 5.2.1 变量值也可以是公式（再求值）

所有变量命名空间（`env` / `conf` / `vars`）的值都遵循同一条规则：

> **值以 `$(` 开头 → 视为公式，取出后再求值一次；否则按普通字符串处理。**

```yaml
# conf.yaml
token: $(json, steps.login.body).data.token    # 公式：注入时再求值
env_name: dev                                   # 普通字符串：原样注入
```

```dotenv
# dev.env
API_PASS=$(shell, "echo -n secret_from_vault")  # env 值也可以是公式
```

完整展开过程（以 `{{ conf.token }}` 为例）：

```text
1. 读取 conf.token 的值 → "$(json, steps.login.body).data.token"
2. 检测到以 "$(" 开头 → 判定为公式
3. 对公式求值 → 从 steps.login.body 取出真实 token
4. 把真实 token 注入到请求
```

约束：

- **只再求值一层**：公式求值结果不再当公式递归展开，避免 `A → B → A` 死循环。
- **检测时机**：变量被引用时（注入到 headers/body/url，或参与 capture/assert 计算）。
- **求值上下文**：与引用处一致，可访问 `env` / `conf` / `vars` / `steps`。
- 若值以 `$(` 开头但公式非法（函数名不认识、括号不配对），报错并指出变量名，不静默当字符串。
- **转义**：确实需要以 `$(` 开头的普通字符串时，写成 `\$(...`，工具不再把它当公式。

这样同一套 `$(...)` 语法既能在配置里直接写公式，也能把公式存在变量里延迟求值。

#### 5.2.2 多候选：`or` 串联

一条表达式可以用 `or` 串联多个候选，**从左到右求值，第一个"有值"的结果胜出**，后面的不再求值（短路）。

典型场景：不同后端/版本返回的字段名不一致、可选字段缺失、给空值兜底。

```yaml
capture:
  # 优先 data.token，没有就 access_token，再没有就 refresh_token
  token: $(json, body).data.token or $(json, body).access_token or $(json, body).refresh_token

  # 末位给字面量兜底
  nickname: $(json, body).data.nickname or $(json, body).data.username or "anonymous"
```

```yaml
headers:
  Authorization: "Bearer {{ $(json, steps.login.body).data.token or $(json, steps.login.body).access_token }}"
```

**"有值"的判定**：

| 求值结果 | 算不算有值 |
| --- | --- |
| JSON `null` | 否 |
| 路径不存在 / 下标越界 | 否 |
| 空字符串 `""` | 否 |
| 纯空白字符串 `"   "` | 否 |
| 数字 `0` | **是** |
| 布尔 `false` | **是** |
| 空数组 `[]` / 空对象 `{}` | **是** |
| 其他非空值 | 是 |

`0` 和 `false` 必须算有值，否则 `page=0`、`enabled=false` 这类合法值会被错误跳过；空数组/空对象属于业务语义（"查到了，但没有数据"），工具不做判断。

> 和编程语言对照：这条链更接近 JS 的 `??`（nullish coalescing），而不是 `||`——只有"没给值"才往后走，`0` / `false` / `[]` / `{}` 都保留。空字符串（含纯空白）一并视为"没给值"，是本工具比 `??` 多的一条约定。

**操作数形式**：

| 形式 | 示例 | 说明 |
| --- | --- | --- |
| 公式 | `$(json, body).data.token` | 完整 `$(...)` 表达式，可带路径 |
| 变量引用 | `vars.token` / `env.TOKEN` / `conf.xxx` | 直接引用，命名空间见 5.1 |
| 字面量 | `"anonymous"` | 双引号包裹，通常放末位兜底 |

规则：

- **只在顶层分割**：括号内、引号内的 `or` 不参与分割，所以 `$(regex, body, "a or b")` 是一个整体，`$(shell, "echo a or b")` 也不会被拆开。
- **短路求值**：前面的候选有值就不再计算后面的，`$(shell, ...)` 也不会被执行。
- **全部为空** → 结果为空字符串，不中断执行；`normal` / `debug` 级别打印一行提示"or 链全部为空"。`or` 本身是容错机制，空值是否可接受交给 `assert` 判断。
- **与 5.2.1 兼容**：变量值以 `$(` 开头且含 `or` 时，整条链作为一个公式，注入时再求值一次。
- **字面量**：不是 `$(...)` 公式、也不以 `env.` / `vars.` / `conf.` 开头的片段，按字面量处理（有引号去引号，无引号原样取用）。建议统一加双引号，避免歧义。
- **转义**：确实需要字面量 `or`（不是分割符）时，用引号包起来，如 `$(regex, body, "foo or bar")`。
- **在 headers / query 里可用数组代替**：`Authorization: [A, B]` 与 `Authorization: 'A or B'` 等价，任选其一（见 4.3 节）。

> YAML 提示：值以 `$(` 开头时按 plain scalar 写即可，但如果整条表达式里含 `: `（冒号加空格）或 ` #`，YAML 会误解析，此时用单引号包裹整个值，例如 `token: '$(regex, body, "id: (\\d+)")'`。

> `or` 只属于取值链。`assert` 条件表达式里的逻辑或写 `||`（见 8.3 节），符号不同，不会混淆。

后续可扩展函数：`$(base64, ...)`、`$(hmac, ...)`、`$(uuid)`、`$(timestamp)` 等（第一版不做）。

---

## 6. 前置调用（`pre`）

### 6.1 基本用法

```yaml
pre:
  - call: "../auth/login"
    as: login
```

- `call`：前置 API 的路径，相对当前 YAML 文件所在目录解析
- `as`：别名，结果挂载到 `steps.<as>` 下；作用域仅限当前 API，绑定到该 `pre` 项这一次执行产生的响应。在当前 API 内必须唯一，重名直接报错；`call` 重复不受限制

执行当前 API 前，自动按声明顺序执行所有前置调用。**同一个 API 可以在一条执行链里出现多次，每次引用都按顺序各执行一次，不按 API 路径去重**；每个 `as` 各自拿到那一次执行的响应。前置调用与当前 API 一视同仁：它自身的 `assert` 和 `capture` 都会执行，`capture` 结果同样写入 `vars`。任一前置调用失败（网络错误、断言失败等），当前 API 直接失败，不再发送请求。

### 6.2 结果引用

前置接口的完整响应挂载在 `steps.<as>` 下：

```yaml
headers:
  Authorization: "Bearer {{ $(json, steps.login.body).data.token }}"
```

响应结构：

```text
steps.login.status              状态码（数字）
steps.login.header.X-Request-Id 响应头（键名访问）
steps.login.body                原始响应文本（字符串）
```

关键点：`steps.login.body` 是**未经解析的原始文本**。要取其中的字段，必须显式用 `$(...)` 公式声明解析方式：

```yaml
# JSON 响应
{{ $(json, steps.login.body).data.token }}

# Form 响应
{{ $(form, steps.login.body).session_id }}

# 文本响应，正则提取
{{ $(regex, steps.login.body, "token=(\\w+)") }}
```

工具不缓存解析后的对象，只缓存原文；每次读取都按配置指定的公式即时解析。这样同一份原文可以被不同方式解读，且不存在自动探测判断错的情形。

### 6.3 循环检测

- 循环依赖（A → B → A）直接报错退出
- 不做按 API 路径的结果去重：`call` 可以重复，同一 API 按请求顺序依次执行多次；但 `as` 在当前 API 内必须唯一，重名直接报错（两者独立：call 重复没关系，as 重复不行）
- `as` 是当前 API 内的局部别名，指向该前置调用那一次请求的响应（对当前 API 来说就是它前面那次请求的结果）

---

## 7. 变量提取（`capture`）

从响应中提取关键信息，写成简洁的 key-value 映射：

```yaml
capture:
  # 固定部分（status / header 直接按固定键取）
  code: status
  reqId: header.X-Request-Id

  # body 是原始文本，用 $(...) 公式显式声明解析方式
  token: $(json, body).data.token or $(json, body).access_token
  firstId: $(json, body).items[0].id
  sessionId: $(form, body).session_id
  orderId: $(regex, body, "订单号: (\\d+)")
```

规则：

- `status`、`header.X-Request-Id` 是固定键，直接取。
- `body` 是原始响应文本，必须用 `$(json, ...)` / `$(form, ...)` / `$(regex, ...)` 声明解析方式（与前置 `steps.<as>.body` 完全相同的策略）。
- 前置接口的字段也能提取：`loginToken: $(json, steps.login.body).data.token`。
- 同一语义有多种字段名/位置时，用 `or` 串联候选（见 5.2.2），capture 到的是第一个有值的。

提取结果存入 `vars.<key>`，后续用 `{{ vars.<key> }}` 引用。

---

## 8. 断言（`assert`）

### 8.1 默认行为

不配置 `assert` 时，默认断言 `status == 200`（等价于 `assert: ['status == 200']`）。

### 8.2 条件表达式（list）

`assert` 只接受 list，每项是一个布尔表达式，支持 `&&` / `||` / `!` 和比较运算，既能做单字段等值校验，也能表达跨字段组合条件。多条之间隐含"与"关系：全部为真才 PASS。

```yaml
assert:
  - 'status == 200'
  - '$(json, body).code == 0'
  - '!$(json, body).data.deleted'
  - 'status == 200 && $(json, body).code == 0'
  - '$(regex, body, "success")'
  - 'time < 2000'
```

原始 body 的文本检查直接用 `$(regex, ...)`：包含写 `$(regex, body, "pattern")`，不包含写 `!$(regex, body, "pattern")`，不需要额外的特殊键。

> **YAML 规则（硬性）**：`assert` 的 list 项一律写成单引号字符串，如 `- 'status == 200'`。原因是以 `!`、`&`、`*`、`[`、`{`、`|`、`>` 开头的裸值会被 YAML 当成语法指示符；统一加引号后不用逐条判断，也避免 `#`、`: ` 这类字符的坑。工具会校验：list 项如果被 YAML 解析成非字符串，报错并提示"条件表达式请用单引号包裹"。

### 8.3 条件表达式语法

运算符、优先级、短路求值都沿用 C / JS 的习惯，没有自定义规则要记。

| 分类 | 运算符 | 示例 |
| --- | --- | --- |
| 等于 / 不等于 | `==` `!=` | `status == 200`、`$(json, body).data.role != "guest"` |
| 大小比较 | `>` `>=` `<` `<=` | `time < 2000`、`$(json, body).data.count > 0` |
| 取反 | `!` | `!$(json, body).data.deleted` |
| 与 / 或 | `&&` `\|\|` | `A && B`、`A \|\| B` |
| 分组 | `( )` | `(A \|\| B) && !C` |

优先级：`!` > 比较类 > `&&` > `\|\|`，与 JS 相同；`&&` / `\|\|` 短路求值，`A && B` 在 A 为假时不再计算 B。复杂条件建议显式加括号。

**正则不设运算符，直接套 `$(regex, ...)` 公式**：

```yaml
assert:
  - '$(regex, body, "order_id=\\d+")'          # body 能匹配到即为真
  - '!$(regex, body, "error: \\w+")'           # body 不含该模式
  - '$(regex, $(json, body).data.html, "<title>(.+)</title>")'
```

`$(regex, text, pattern)` 的返回值决定真值：

| 情况 | 返回值 | 作为条件 |
| --- | --- | --- |
| 不匹配 | `null` | 假 |
| 匹配，无捕获组 | 整个匹配文本 | 非空即真 |
| 匹配，有捕获组 | 第一个捕获组 | 非空即真 |

所以条件里写正则时建议**不要捕获组**，或者只用来判断"有没有"。

**裸值当真值用时的判定（与 JS 一致）**：`null`、路径缺失、`false`、`0`、`""`、`NaN` → 假；其余（含 `[]`、`{}`）→ 真。

空数组在 JS 里也是真值，所以 `$(json, body).data.items` 单独作为条件永远是真；要判空请写 `$(json, body).data.items[0] == null`（下标越界返回 null）。

> `or` 取值链的"有值"判定与这里的"真值"判定是两套规则：`0` / `false` / `[]` / `{}` 在 `or` 链里算有值，但在布尔条件里 `0` / `false` 为假、`[]` / `{}` 为真。前者回答"有没有给值"，后者回答"条件成不成立"。

**两侧类型不一致时按字符串比较**：如 `$(json, body).data.id == "12345"` 能匹配字符串 `"12345"` 和数字 `12345`。

> `or` 只用于**取值链**的候选回退（5.2.2）；布尔条件里的逻辑或写 `||`，两者符号不同，不会混淆。

**条件里可以引用的值**：

| 写法 | 含义 |
| --- | --- |
| `status` | HTTP 状态码 |
| `header.<名字>` | 响应头 |
| `$(json, body).<路径>` / `$(form, body).<key>` / `$(regex, body, "模式")` | 按显式声明的格式读 body |
| `$(json, steps.<as>.body).<路径>` | 前置响应 |
| `vars.<名字>` / `env.<名字>` / `conf.<路径>` | 变量 |
| `body` | 原始响应文本，配合 `$(regex, body, ...)` 用 |
| `time` | 响应耗时（毫秒） |

### 8.4 响应引用路径

响应分三个区域，写法与 `capture`、前置引用完全一致：

| 区域 | 写法 | 说明 |
| --- | --- | --- |
| 状态码 | `status` | 固定值，直接断言 |
| 响应头 | `header.<名字>` | 固定键，直接断言 |
| JSON body | `$(json, body).<路径>` | 显式按 JSON 解析，点路径取值 |
| Form body | `$(form, body).<key>` | 显式按 form-urlencoded 解析 |
| 文本 body | `$(regex, body, "模式")` | 显式按正则匹配 |
| 前置响应 | `$(json, steps.<as>.body).<路径>` | 对前置的原始文本按指定方式解析 |

`body` 是原始响应文本，工具不自动判断类型、不缓存解析结果。解析方式完全由配置里用的公式（`$(json, ...)` / `$(form, ...)` / `$(regex, ...)`）决定。同一份原文可以用不同公式反复读取。

字段名不统一的场景，建议先在 `capture` 里用 `or` 收敛成一个变量，再写 `vars.<名字> == 123`，避免在断言里堆过长的表达式。

> 这取代了之前“按响应头/内容自动探测”的方案：把判断权交给配置，消除了服务端响应头不准时的歧义。因此也**不再需要**“响应头与内容不符”的警告机制——工具既然不探测，就没有可对比的对象；解析错了会直接体现为断言失败或取值失败，更直接。

### 8.5 失败输出

断言失败时，明确指出哪条失败，并给出实际值：

```text
FAIL: status == 200                     actual = 500
FAIL: $(json, body).code == 0           actual = 1001
FAIL: !$(json, body).data.deleted       actual = true
```

失败与成功一样，在 normal 及以上级别输出结构化的请求段与响应段——失败时恰恰最需要看服务端返回了什么。仍受 loglevel 约束：`quiet` 下每条请求只输出一行 `METHOD url PASS|FAIL`（`METHOD url` 橘色，PASS 绿 / FAIL 红），不列断言明细，`normal` 及以上才有完整请求与响应段与 FAIL 明细行。

非交互模式退出码非 0；交互式 shell 不退出，继续等待下一条命令。

---

## 9. 交互式 Shell

### 9.1 启动流程

```text
$ apitool ./my-api-project

选择环境：
  1) dev
  2) test
  3) prod
> 1

my-api-project[dev] / $
```

### 9.2 命令列表

| 命令 | 说明 |
| --- | --- |
| `ls` | 列出当前目录的子目录和 API 文件 |
| `cd <目录>` | 进入子目录，支持多级路径、`..` 与 `/`（相对项目根） |
| `cd ..` / `back` | 返回上级目录 |
| `cd /` | 回到根目录 |
| `pwd` | 显示当前虚拟路径 |
| `run <api>` | 执行 API，支持多级路径（如 `user/list`）、`..` 与 `/` |
| `show <api>` | 打印展开后的请求（不发送），输出格式化、便于阅读的 YAML |
| `curl <api>` | 打印展开后的请求（不发送），输出格式化、可直接复制的 curl 命令 |
| `env` | 显示当前环境变量（原样显示，不脱敏） |
| `help` | 显示帮助 |
| `exit` / `quit` | 退出 |

### 9.3 交互特性

- **Tab 补全**：补全命令名、目录名、API 文件名；路径按级解析，每一级都能继续补全（如 `cd user/<TAB>`、`run user/<TAB>`），`..` 与前导 `/` 也可补全
- **↑↓ 历史**：命令历史只保存在内存中，不写入文件
- **直接执行 API**：输入文件名（如 `login`）等价于 `run login`
- **失败不退出 shell**：`run` 失败仍停在当前目录继续等待命令；失败结果按 loglevel 呈现（normal/debug 为 FAIL 明细行，quiet 为请求行内联 FAIL），非交互模式的退出码非 0

### 9.4 执行输出示例

```text
my-api-project[dev] /auth $ run login
POST https://dev.example.com/v1/auth/login
headers(2):
 - Content-Type: application/json
 - User-Agent: apitool/0.1
body(48):
 - { "phone": "17621875615", "password": "123456" }

response.time: 128ms
response.headers(1):
 - content-type: application/json
response.body(42):
 - {"code":0,"data":{"token":"eyJhbGciOi..."}}
response.capture(1):
 - token: eyJhbGciOi...
```

说明：`headers(N)` / `body(N)` / `capture(N)` 中的 N 是条数 / 字节长度 / 变量个数；请求段在请求发出前先打印，响应回来后再打印空行、耗时、响应段（两者间空一行）。`response.time: <毫秒>ms` 与 `response.capture(N)` 都仅在 `debug` 显示：`time` 位于 `response.headers` 之前，`capture(N)` 位于 `response.body` 之后。

**着色方案**：在终端（非管道）且未设置 `NO_COLOR` 时——请求行 `METHOD url` 为**橘色**；所有标题（`headers(N):` / `body(N):` / `response.time:` / `response.headers(N):` / `response.body(N):` / `response.capture(N):`）为**浅灰**；所有列表项（含前导 `-`）与内容（请求头、请求体、响应 header / body、capture）统一为**白色**——请求段与响应段格式一致。管道输出或 `NO_COLOR` 下所有颜色自动关闭。`quiet` 级别每条请求只输出一行 `METHOD url PASS|FAIL`（`METHOD url` 橘色，PASS 绿 / FAIL 红），不展示列表内容。

`curl` 命令只打印、不发送：

```text
my-api-project[dev] /auth $ curl login
curl -X POST 'https://dev.example.com/v1/auth/login' \
  -H 'Content-Type: application/json' \
  -H 'X-Tenant: dev-001' \
  --data-raw '{"username":"dev_user","password":"dev_pass_from_vault"}'
```

`curl` 输出的是展开后的真实值，不做脱敏，便于直接复制执行；含敏感信息时注意终端历史。

---

## 10. 命令行参数

```text
apitool <项目目录> [选项]

选项：
  --env <name>              跳过环境选择，直接使用指定环境
  --loglevel <level>        输出详细程度：quiet | normal | debug（默认 normal）
  --run <api>               非交互执行单个 API，退出码 0 成功 / 1 失败
  -h, --help                显示帮助
  -v, --version             显示版本
```

项目目录必须显式指定，省略时直接报错退出。

### 10.1 loglevel 各级别行为

| 级别 | 输出内容 |
| --- | --- |
| `quiet` | 每条请求输出一行 `METHOD url PASS|FAIL`（`METHOD url` 橘色，PASS 绿 / FAIL 红），成功失败都在同一行展示结果，不展示请求/响应内容与断言明细 |
| `normal`（默认） | 输出结构化请求段与响应段（见 §9.4），失败时额外输出 FAIL 行 |
| `debug` | 在 normal 基础上，额外输出 `response.time: <毫秒>ms`（response.headers 前）、`response.capture(N)`（response.body 后）与变量展开细节 |

说明：

- `verbose` 已移除，仅保留 `quiet` / `normal` / `debug` 三级，默认 `normal`。
- `quiet` 适合脚本里快速看到执行了哪些请求及是否失败：每条请求一行、末尾内联 PASS/FAIL，退出码始终反映结果。
- `debug` 输出的变量值可能包含敏感信息，仅在本地调试时使用。
- `loglevel` 也可以在 `conf.yaml` 里设置默认值，命令行参数优先。

### 10.2 日志分级与颜色

所有输出按级别分类，用颜色区分。颜色方案（终端 ANSI 色）：

| 级别 | 前缀 | 颜色 | 说明 |
| --- | --- | --- | --- |
| 失败 | `FAIL` | 红色 | 断言失败或执行出错 |
| 警告 | `WARN` | 黄色 | 预留（第一版无固定 WARN 场景） |
| 普通信息 | `INFO` | 白色/默认 | capture 变量值等常规输出 |
| 调试 | `DEBUG` | 灰色/暗色 | 变量展开细节、前置过程、原始响应头 |

各级别具体输出内容：

**FAIL（红色）**

- 断言失败时，逐条列出失败项：
  ```text
  FAIL: status == 200                     actual = 500
  FAIL: $(json, body).code == 0           actual = 1001
  ```
- 执行出错时（网络错误、shell 公式失败、循环依赖等），输出错误原因一行。
- 所有级别都输出，不受 loglevel 抑制。

**WARN（黄色）**

- 第一版暂无固定的 WARN 场景（响应解析已改为显式函数，不再有“头/内容不符”告警）。
- 预留给后续：如变量未定义、字段被覆盖等不阻断执行的提示。
- 出现在 normal / debug 级别；quiet 级别抑制。

**INFO（白色/默认）**

- 请求行：`<method> <url>`（含展开后的 query）。
- 响应体：原始文本原样输出（工具不做格式化，避免与配置指定的解析方式混淆）。
- 出现在 normal / debug 级别；quiet 级别抑制。

**DEBUG（灰色/暗色）**

- 前置调用过程（每个 `pre.call` 的执行结果）。
- 变量展开细节（`{{ ... }}` 展开前后的值）。
- 原始响应头。
- 仅出现在 debug 级别。

颜色实现用 `owo-colors`（或 `colored`），只染色前缀标签和关键值，避免整屏花哨。无色终端（如重定向到文件）自动降级为纯文本前缀。

---

## 11. 技术实现

### Rust 依赖库

| 用途 | 库 |
| --- | --- |
| CLI 参数解析 | `clap` |
| 交互式 shell | `rustyline`（Tab 补全、历史） |
| HTTP 客户端 | `reqwest`（阻塞模式 / 同步执行器），默认 `danger_accept_invalid_certs(true)` 信任所有证书 |
| 环境文件解析 | `dotenvy` |
| YAML 解析 | `serde_yaml` |
| JSON 处理 | `serde_json` |
| JSONPath | `jsonpath_lib` 或轻量自研 |
| 正则 | `regex` |
| 终端颜色 | `owo-colors` 或 `colored` |

### 模块划分（建议）

```text
src/
├── main.rs          入口，CLI 解析
├── config.rs        conf.yaml、xxx.env 和 API YAML 配置解析
├── shell.rs         交互式 shell（rustyline）
├── executor.rs      执行器 trait + HttpExecutor、前置调用、变量注入
├── extract.rs       capture / assert 的路径解析与条件求值（比较、and/or/not）
├── expr.rs          变量插值、`$()` 公式求值（json/form/regex/shell）、`or` 候选链
└── output.rs        结果输出格式化
```

---

## 12. 执行流程

```text
1. 解析 CLI 参数，确定项目根目录
2. 加载 conf.yaml（默认头、超时、loglevel；不存在则用内置默认值）
3. 扫描 xxx.env 文件，选择环境（或 --env 指定）
4. 加载环境变量（只读取键值，不预先求值公式；`$(...)` 在被引用时求值，支持 `or` 短路）
5. 进入交互式 shell
6. 用户选择 API（cd / ls / run；show / curl 只打印不发送）
7. 解析 API YAML，展开变量，合并 conf.yaml 的默认头
8. 执行 pre 依赖链（按声明顺序依次执行，带循环检测；`call` 可重复、同一 API 可多次执行、不按路径去重，但 `as` 在当前 API 内必须唯一；任一前置失败即整体失败）
9. 发送 HTTP 请求（默认信任所有证书）
10. 保存原始响应文本到 steps（status / header / body 原文，不做类型探测，不缓存解析结果）
11. 执行 capture 提取变量（按配置里的函数即时解析；前置调用同样执行自己的 capture，写入 vars）
12. 执行 assert 断言（条件表达式列表，不写则默认 status == 200）
13. 按 loglevel 输出结构化请求段与响应段，断言失败时输出 FAIL 行
```

---

## 13. 扩展性设计

第一版只实现普通 HTTP 请求，但架构上做两处轻量预留，确保后续加 WebSocket / SSE 时不推倒重来。这两处预留**不增加第一版的实现复杂度**。

### 13.1 协议标识字段

API 配置预留一个可选的 `type` 字段，默认 `http`：

```yaml
type: http          # 可选，默认 http；未来可填 websocket / sse
method: GET
url: '{{ env.HOST }}/users'
```

第一版解析器看到非 `http` 的 `type` 就报“暂不支持”，但字段本身先留着，未来新增协议时配置格式不用改。

### 13.2 执行器抽象

请求执行层用一个统一的 trait 抽象，HTTP 是第一个实现：

```text
trait RequestExecutor {
    fn execute(&self, req: &Request) -> Result<Response>;
}

HttpExecutor       ← 第一版实现
WebSocketExecutor  ← 后续扩展
SseExecutor        ← 后续扩展
```

`Response` 结构（status / header / body）也统一定义，capture / assert 层只依赖这个结构，不关心底层是哪种协议。这样加新协议时，**capture、assert、变量、shell 导航这些上层逻辑全部不用动**。

### 13.3 后续扩展清单（第一版不做）

- **WebSocket**：`tokio-tungstenite`，新增 `WebSocketExecutor`
- **SSE**：流式响应，新增 `SseExecutor`
- **全屏 TUI**：ratatui 做文件浏览器风格界面
- **请求体更多格式**：protobuf、graphql 等
- **HTML 的 CSS 选择器提取**：作为 `body.css(...)` 可选增强
- **并发执行多个 API**：批量测试场景。第一版用同步执行器，后期加并发时需把执行器改为异步（async + tokio），并在本 app 内加并发调度模式（复用同一套配置与执行逻辑，不另起独立工具）。此改造当前不做，先记在此。
- **测试报告输出**：JSON / HTML 格式报告

---

## 14. 已确认设计决策

- [x] `request.headers` 与 API `headers` 的合并策略：API 同名头**整体覆盖**全局默认值，包括数组候选，不逐项合并；headers 多候选既可用数组，也可用 `or` 串联。
- [x] `show <api>` 输出结构化请求段（与 `run` 的请求段同格式）；另提供 `curl <api>`，输出格式化、可直接复制的 curl 请求（只打印，不发送，不做脱敏）。
- [x] `or` 链的"有值"判定：`null` / 路径缺失 / 空字符串 / 纯空白算空，`0` / `false` / `[]` / `{}` **算有值**（近似 JS `??`）。它与 `assert` 条件里的真值判定是两套规则，后者与 JS 一致。
- [x] `assert` **只保留条件表达式 list 写法**，移除 map 等值断言；默认断言为 `status == 200`。
- [x] `headers` / `query` 的多候选模式一致：都支持数组候选（取第一个有值的、短路、全空则不发送）与 `or` 候选链；`query` 数组不再表示重复参数。

其他已确认的规则：`$(...)` 公式在被引用时惰性求值（与 `or` 短路一致）；`pre` 前置调用必须执行成功，失败即整体失败，其 `assert` / `capture` 与当前 API 一视同仁；`pre` 按声明顺序依次执行，`call` 可重复、同一 API 可多次执行、不按路径去重，`as` 是当前 API 内的局部别名、绑定到那一次前置请求的响应且在当前 API 内必须唯一（重名报错）；`env` 命令原样显示变量值、不脱敏；交互式 shell 中 `run` 失败只打印 FAIL、不退出，非交互模式退出码非 0；项目目录必须显式指定，未传直接报错退出，`--env` 指定的环境不存在则报错退出。
