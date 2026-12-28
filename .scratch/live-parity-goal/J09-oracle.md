# J09 Oracle：Settings 各分区与多 Host 严格隔离

## Paseo & Spec 基线
- **Providers**：稳定排序、展示 CLI 版本与模型数、`omp` 默认关闭且支持行级启用开关并重启持久化；`kimi`/`pi` 冷目录（`OnDemand` 未探测）必须明确区分于“0 模型”。
- **多 Host 严格隔离**：切换 Host 时立即清空旧 Host 瞬态结果，递增请求序号并丢弃所有过期在途响应，严禁串写。
- **Devices & 其他分区**：支持 `lyrel://` / `paseo://` 配对深链预填，以及 MCP / Usage / Speech / Plugins / About 完整渲染。
