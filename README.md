# docklet-ext-explain

[Docklet](https://github.com/SliverKeigo/docklet-app) 的可选 **执行计划诊断（Explain Visualizer）** 扩展（纯 Rust 实现，零运行期依赖，单文件 < 500 KB）。预编译发布覆盖 macOS（`arm64` / `x64`）、Linux（`x64`）与 Windows（`x64`）。

## 功能特性

- **五方言执行计划解析**（查询结果面板标题栏 →「可视化执行计划诊断」或 `⌘P`）：支持 **Oracle**（`DBMS_XPLAN` / `PLAN_TABLE`）、**PostgreSQL**（`EXPLAIN (FORMAT JSON)` 与文本计划树 / `ANALYZE`）、**MySQL / MariaDB**（表格 `EXPLAIN` 与 `FORMAT=JSON`）、**SQL Server**（`SET SHOWPLAN_TEXT` / `SET STATISTICS PROFILE`）以及 **SQLite**（`EXPLAIN QUERY PLAN`）。
- **可视化成本占比与风险诊断**：构建层级执行计划树与节点成本 / 耗时 / 行数占比进度条；自动高亮标记全表扫描（`TABLE ACCESS FULL` / `Seq Scan` / `Table Scan` / `Clustered Index Scan` / `ALL` / `SCAN`）、笛卡尔积（`CARTESIAN`）、临时排序与临时表（`Using filesort` / `Using temporary` / `TEMP B-TREE`）等性能隐患并给出优化建议。
- **灵活输入与导出**：默认直接读取当前查询结果，也支持手动粘贴外部执行计划文本、仅过滤风险节点，以及导出 Markdown 诊断报告。

## 安装

在 Docklet 的 **设置 → 扩展** 中找到「执行计划诊断 (Explain)」点击手动安装即可（永不静默自动下载），或本地构建后选择 **从本地目录安装…**。

## 本地开发与测试

```sh
cargo test
cargo build --release
mkdir -p dist/explain-visualizer
cp target/release/docklet-ext-explain manifest.json dist/explain-visualizer/
```

## 发布

同步更新 `Cargo.toml` 与 `manifest.json` 中的 `version`，推送后打 tag `v<version>`。GitHub Actions 会交叉构建四平台安装包并连同 `extension.json` 发布到 Releases。

## License

[MIT](./LICENSE)
