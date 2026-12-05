# 工单跟踪：GitHub

规格进入 GitHub Issues。PR 不作为外部特性请求。写入工单、认领、关闭或合入时，以用户授权的对象和操作为界。

多工单规格以原生 sub-issue 表示归属，以 blocked-by 表示先后。无法建立原生关系时，在正文使用 `Part of #<parent>` 和 `Blocked by: #<n>`。就绪表示没有未关闭 blocker 且无人认领。编号可能指向 issue 或 PR，核对类型后再操作。

分诊采用 [项目标签](triage-labels.md)。已发布分支使用 `--force-with-lease` 前先确认允许改写。PR 以 squash 合入，保留主线历史。清理限本次拥有且获准处置的资源。
