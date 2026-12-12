# docklet-ext-explain

[Docklet](https://github.com/SliverKeigo/docklet-app) 的可选外部工具扩展：将 **Oracle / PostgreSQL / MySQL / SQLite** 的执行计划（`EXPLAIN` / `EXPLAIN ANALYZE` / `DBMS_XPLAN`）解析为可视化计划树、成本/耗时占比条，并自动标记全表扫描、笛卡尔积与临时排序等性能风险。

## 功能

- 支持 **PostgreSQL**（`EXPLAIN (FORMAT JSON)` 与文本树格式）、**Oracle**（`DBMS_XPLAN` 表格）、**MySQL / MariaDB**（表格 `EXPLAIN` 与 `FORMAT=JSON`）与 **SQLite**（`EXPLAIN QUERY PLAN`）。
- 自动计算每个执行节点的成本/耗时/行数占比进度条。
- 自动诊断全表扫描（`TABLE ACCESS FULL` / `Seq Scan` / `type=ALL` / `SCAN`）、笛卡尔积（`MERGE JOIN CARTESIAN`）、临时排序与临时表（`Using filesort` / `Using temporary` / `USE TEMP B-TREE`）。
- 支持导出 Markdown 诊断报告。

## 安装

在 Docklet「设置 → 扩展」中手动安装，或本地构建后通过目录安装：

```sh
cargo build --release
```

## License

[MIT](./LICENSE)
