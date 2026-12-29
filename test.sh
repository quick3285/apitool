#!/usr/bin/env bash
# 一键验证 examples/demo：启动 mock 服务 → 跑完所有示例 API → 自动关闭服务。
set -euo pipefail
cd "$(dirname "$0")"

python3 examples/mock_server.py &
server_pid=$!
trap 'kill "$server_pid" 2>/dev/null || true' EXIT
sleep 1

cargo build --release
bin=./target/release/apitool

"$bin" examples/demo --env dev --run health
"$bin" examples/demo --env dev --run auth/login
"$bin" examples/demo --env dev --run user/list
"$bin" examples/demo --env dev --run order/create
# 故意失败的示例：验证 FAIL 输出，不影响脚本结果
"$bin" examples/demo --env dev --run user/fail --loglevel quiet || true
