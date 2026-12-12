use std::collections::HashMap;
use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Request {
    #[serde(default)]
    dialect: String,
    #[serde(default)]
    options: Value,
    #[serde(default)]
    data: Value,
}

#[derive(Debug, Clone)]
struct PlanNode {
    depth: usize,
    operation: String,
    target: Option<String>,
    cost: Option<f64>,
    actual_ms: Option<f64>,
    rows: Option<f64>,
    detail: Vec<String>,
    risk: Option<RiskAlert>,
}

#[derive(Debug, Clone)]
struct RiskAlert {
    tone: &'static str, // "danger" | "warning"
    badge: &'static str,
    reason: String,
    advice: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ReportItem {
    title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    badge: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tone: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    meta: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    share: Option<f64>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ReportSection {
    title: String,
    items: Vec<ReportItem>,
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum ExtView {
    Report {
        label: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        summary: Option<String>,
        sections: Vec<ReportSection>,
    },
    Markdown {
        label: String,
        text: String,
    },
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ExtExport {
    label: String,
    file_name: String,
    ext: String,
    content: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Response {
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    subtitle: Option<String>,
    views: Vec<ExtView>,
    exports: Vec<ExtExport>,
}

fn cell_text(v: &Value) -> String {
    match v {
        Value::Object(map) => match map.get("type").and_then(Value::as_str) {
            Some("null") => String::new(),
            Some("bytes") => "<bytes>".into(),
            _ => match map.get("value") {
                Some(Value::String(s)) => s.clone(),
                Some(other) => other.to_string(),
                None => String::new(),
            },
        },
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn classify_risk(op: &str, target: Option<&str>, extra: &[String]) -> Option<RiskAlert> {
    let upper = op.to_uppercase();
    let extra_upper = extra.join(" ").to_uppercase();
    let tbl = target.unwrap_or("目标表");

    if upper.contains("CARTESIAN") || upper.contains("CROSS JOIN") {
        return Some(RiskAlert {
            tone: "danger",
            badge: "笛卡尔积",
            reason: format!("{op} 产生了笛卡尔积连接"),
            advice: "请检查 JOIN 是否缺少 ON 关联条件，避免行数呈乘积级爆炸。".into(),
        });
    }
    if upper.contains("TABLE ACCESS FULL")
        || upper == "SEQ SCAN"
        || upper.starts_with("SEQ SCAN ")
        || upper == "ALL"
        || upper.contains("TABLE SCAN")
        || upper.contains("CLUSTERED INDEX SCAN")
        || (upper.starts_with("SCAN ") && !upper.contains("INDEX") && !upper.contains("SUBQUERY"))
    {
        return Some(RiskAlert {
            tone: "danger",
            badge: "全表扫描",
            reason: format!("对 {tbl} 执行了全表扫描（{op}）"),
            advice: format!("建议检查 WHERE / JOIN 条件列是否在 {tbl} 上建立了合适的索引，或避免在索引列上套用函数。"),
        });
    }
    if upper == "INDEX"
        || upper.contains("INDEX FULL SCAN")
        || upper.contains("INDEX FAST FULL SCAN")
        || upper == "INDEX SCAN"
        || upper.starts_with("INDEX SCAN(")
    {
        return Some(RiskAlert {
            tone: "warning",
            badge: "全索引扫描",
            reason: format!("扫描了 {tbl} 的整棵索引树（{op}）"),
            advice: "确认查询过滤条件是否命中复合索引的最左前缀。".into(),
        });
    }
    if extra_upper.contains("USING FILESORT")
        || extra_upper.contains("USING TEMPORARY")
        || upper.contains("TEMP B-TREE")
        || upper.contains("SORT ORDER BY")
        || upper == "SORT"
    {
        return Some(RiskAlert {
            tone: "warning",
            badge: "临时排序/临时表",
            reason: format!("执行节点「{op}」触发了额外排序或临时表开销"),
            advice: "可考虑让复合索引覆盖 ORDER BY / GROUP BY 列顺序以消除额外排序。".into(),
        });
    }
    None
}

fn parse_number_token(s: &str) -> Option<f64> {
    let cleaned = s.trim().trim_end_matches(|c: char| !c.is_ascii_digit() && c != '.' && c != 'K' && c != 'M' && c != 'G' && c != 'k' && c != 'm');
    if cleaned.is_empty() {
        return None;
    }
    let last = cleaned.chars().last().unwrap();
    let (num_part, mult) = match last {
        'K' | 'k' => (&cleaned[..cleaned.len() - 1], 1_000.0),
        'M' | 'm' => (&cleaned[..cleaned.len() - 1], 1_000_000.0),
        'G' | 'g' => (&cleaned[..cleaned.len() - 1], 1_000_000_000.0),
        _ => (cleaned, 1.0),
    };
    num_part.replace(',', "").parse::<f64>().ok().map(|n| n * mult)
}

fn parse_pg_json_node(node: &Value, depth: usize, out: &mut Vec<PlanNode>) {
    let Some(obj) = node.as_object() else { return };
    let op = obj.get("Node Type").and_then(Value::as_str).unwrap_or("Plan").to_string();
    let rel = obj.get("Relation Name").and_then(Value::as_str);
    let idx = obj.get("Index Name").and_then(Value::as_str);
    let target = match (rel, idx) {
        (Some(r), Some(i)) => Some(format!("{r} ({i})")),
        (Some(r), None) => Some(r.to_string()),
        (None, Some(i)) => Some(i.to_string()),
        (None, None) => None,
    };
    let cost = obj.get("Total Cost").and_then(Value::as_f64);
    let actual_ms = obj.get("Actual Total Time").and_then(Value::as_f64);
    let rows = obj.get("Actual Rows").and_then(Value::as_f64).or_else(|| obj.get("Plan Rows").and_then(Value::as_f64));
    let mut detail = Vec::new();
    for key in ["Filter", "Index Cond", "Hash Cond", "Join Filter", "Sort Key", "Group Key"] {
        if let Some(v) = obj.get(key) {
            let text = match v {
                Value::String(s) => s.clone(),
                Value::Array(arr) => arr.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "),
                _ => continue,
            };
            if !text.is_empty() {
                detail.push(format!("{key}: {text}"));
            }
        }
    }
    let risk = classify_risk(&op, target.as_deref(), &detail);
    out.push(PlanNode { depth, operation: op, target, cost, actual_ms, rows, detail, risk });
    if let Some(children) = obj.get("Plans").and_then(Value::as_array) {
        for child in children {
            parse_pg_json_node(child, depth + 1, out);
        }
    }
}

fn parse_mysql_json_node(node: &Value, depth: usize, out: &mut Vec<PlanNode>) {
    let Some(obj) = node.as_object() else { return };
    if let Some(qb) = obj.get("query_block") {
        let cost = qb
            .get("cost_info")
            .and_then(|c| c.get("query_cost"))
            .and_then(|v| v.as_f64().or_else(|| v.as_str().and_then(|s| s.parse().ok())));
        out.push(PlanNode {
            depth,
            operation: "QUERY BLOCK".into(),
            target: None,
            cost,
            actual_ms: None,
            rows: None,
            detail: Vec::new(),
            risk: None,
        });
        parse_mysql_json_node(qb, depth + 1, out);
        return;
    }
    if let Some(ord) = obj.get("ordering_operation") {
        let mut detail = Vec::new();
        if ord.get("using_filesort").and_then(Value::as_bool) == Some(true) {
            detail.push("Using filesort".into());
        }
        if ord.get("using_temporary_table").and_then(Value::as_bool) == Some(true) {
            detail.push("Using temporary".into());
        }
        let risk = classify_risk("ORDERING", None, &detail);
        out.push(PlanNode { depth, operation: "ORDERING".into(), target: None, cost: None, actual_ms: None, rows: None, detail, risk });
        parse_mysql_json_node(ord, depth + 1, out);
    }
    if let Some(grp) = obj.get("grouping_operation") {
        let mut detail = Vec::new();
        if grp.get("using_temporary_table").and_then(Value::as_bool) == Some(true) {
            detail.push("Using temporary".into());
        }
        let risk = classify_risk("GROUPING", None, &detail);
        out.push(PlanNode { depth, operation: "GROUPING".into(), target: None, cost: None, actual_ms: None, rows: None, detail, risk });
        parse_mysql_json_node(grp, depth + 1, out);
    }
    if let Some(nl) = obj.get("nested_loop").and_then(Value::as_array) {
        for item in nl {
            parse_mysql_json_node(item, depth, out);
        }
    }
    if let Some(tbl) = obj.get("table").and_then(Value::as_object) {
        let access = tbl.get("access_type").and_then(Value::as_str).unwrap_or("TABLE").to_string();
        let name = tbl.get("table_name").and_then(Value::as_str).map(String::from);
        let rows = tbl.get("rows_examined_per_scan").and_then(Value::as_f64);
        let cost = tbl
            .get("cost_info")
            .and_then(|c| c.get("prefix_cost").or_else(|| c.get("read_cost")))
            .and_then(|v| v.as_f64().or_else(|| v.as_str().and_then(|s| s.parse().ok())));
        let mut detail = Vec::new();
        if let Some(key) = tbl.get("key").and_then(Value::as_str) {
            detail.push(format!("使用索引: {key}"));
        }
        if let Some(cond) = tbl.get("attached_condition").and_then(Value::as_str) {
            detail.push(format!("条件: {cond}"));
        }
        let risk = classify_risk(&access, name.as_deref(), &detail);
        out.push(PlanNode { depth, operation: access, target: name, cost, actual_ms: None, rows, detail, risk });
    }
}

fn try_parse_json_plan(text: &str) -> Option<Vec<PlanNode>> {
    let trimmed = text.trim();
    if !(trimmed.starts_with('[') || trimmed.starts_with('{')) {
        return None;
    }
    let val: Value = serde_json::from_str(trimmed).ok()?;
    let mut nodes = Vec::new();
    if let Some(arr) = val.as_array() {
        for item in arr {
            if let Some(plan) = item.get("Plan") {
                parse_pg_json_node(plan, 0, &mut nodes);
            }
        }
    } else if val.get("Plan").is_some() {
        parse_pg_json_node(val.get("Plan").unwrap(), 0, &mut nodes);
    } else if val.get("query_block").is_some() {
        parse_mysql_json_node(&val, 0, &mut nodes);
    }
    if nodes.is_empty() { None } else { Some(nodes) }
}

fn extract_metric(line: &str, key: &str) -> Option<f64> {
    let pos = line.find(key)?;
    let rest = &line[pos + key.len()..];
    // Handle ranges like `cost=0.00..45.20` or `actual time=0.02..1.45` -> take upper bound after `..`.
    let token_end = rest.find(|c: char| c.is_whitespace() || c == ')').unwrap_or(rest.len());
    let token = &rest[..token_end];
    let target = token.rsplit("..").next().unwrap_or(token);
    target.parse::<f64>().ok()
}

fn parse_oracle_xplan(lines: &[String]) -> Option<Vec<PlanNode>> {
    // Detect Oracle DBMS_XPLAN header: `| Id  | Operation ... |`
    let header_idx = lines.iter().position(|l| l.contains("| Id") && l.contains("| Operation"))?;
    let header_cols: Vec<String> = lines[header_idx]
        .split('|')
        .map(|s| s.trim().to_uppercase())
        .collect();
    let idx_op = header_cols.iter().position(|c| c == "OPERATION")?;
    let idx_name = header_cols.iter().position(|c| c == "NAME");
    let idx_rows = header_cols.iter().position(|c| c == "ROWS" || c == "E-ROWS" || c == "A-ROWS");
    let idx_cost = header_cols.iter().position(|c| c.starts_with("COST"));

    let mut nodes = Vec::new();
    for line in &lines[header_idx + 1..] {
        if !line.trim_start().starts_with('|') {
            if !nodes.is_empty() {
                break;
            }
            continue;
        }
        let parts: Vec<&str> = line.split('|').collect();
        if parts.len() <= idx_op {
            continue;
        }
        let id_cell = parts.get(1).copied().unwrap_or("").trim();
        let id_digits = id_cell.trim_start_matches('*').trim();
        if id_digits.is_empty() || !id_digits.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let raw_op = parts[idx_op];
        let trimmed_start = raw_op.trim_start();
        let leading_spaces = raw_op.len().saturating_sub(trimmed_start.len());
        let depth = leading_spaces.saturating_sub(1);
        let op = trimmed_start.trim().to_string();
        let target = idx_name
            .and_then(|i| parts.get(i))
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(String::from);
        let rows = idx_rows.and_then(|i| parts.get(i)).and_then(|s| parse_number_token(s));
        let cost = idx_cost
            .and_then(|i| parts.get(i))
            .and_then(|s| s.split_whitespace().next())
            .and_then(parse_number_token);
        let mut detail = Vec::new();
        if id_cell.starts_with('*') {
            detail.push("含谓词过滤（*）".into());
        }
        let risk = classify_risk(&op, target.as_deref(), &detail);
        nodes.push(PlanNode { depth, operation: op, target, cost, actual_ms: None, rows, detail, risk });
    }
    if nodes.is_empty() { None } else { Some(nodes) }
}

fn parse_pg_text_plan(lines: &[String]) -> Option<Vec<PlanNode>> {
    let mut nodes = Vec::new();
    for line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("Planning Time:") || trimmed.starts_with("Execution Time:") {
            continue;
        }
        if line.contains("(cost=") || trimmed.starts_with("->") {
            let leading = line.len().saturating_sub(line.trim_start().len());
            let clean = trimmed.trim_start_matches("->").trim();
            let op_end = clean.find("  (").or_else(|| clean.find(" (")).unwrap_or(clean.len());
            let head = clean[..op_end].trim();
            let (op, target) = if let Some((left, right)) = head.split_once(" on ") {
                (left.trim().to_string(), Some(right.trim().to_string()))
            } else {
                (head.to_string(), None)
            };
            let cost = extract_metric(clean, "cost=");
            let actual_ms = extract_metric(clean, "actual time=");
            let rows = extract_metric(clean, "rows=");
            let depth = if trimmed.starts_with("->") { (leading / 6).saturating_add(1) } else { 0 };
            let risk = classify_risk(&op, target.as_deref(), &[]);
            nodes.push(PlanNode { depth, operation: op, target, cost, actual_ms, rows, detail: Vec::new(), risk });
        } else if let Some(last) = nodes.last_mut() {
            last.detail.push(trimmed.to_string());
            if last.risk.is_none() {
                last.risk = classify_risk(&last.operation, last.target.as_deref(), &last.detail);
            }
        }
    }
    if nodes.is_empty() { None } else { Some(nodes) }
}

fn parse_tabular_result(columns: &[String], rows: &[Vec<String>]) -> Option<Vec<PlanNode>> {
    let lower: Vec<String> = columns.iter().map(|c| c.to_lowercase()).collect();
    let col_idx = |name: &str| lower.iter().position(|c| c == name);

    // 1. SQLite EXPLAIN QUERY PLAN (`id`, `parent`, `notused`, `detail`)
    if let (Some(i_id), Some(i_parent), Some(i_detail)) = (col_idx("id"), col_idx("parent"), col_idx("detail")) {
        let mut depths: HashMap<String, usize> = HashMap::new();
        let mut nodes = Vec::new();
        for row in rows {
            let id = row.get(i_id).cloned().unwrap_or_default();
            let parent = row.get(i_parent).cloned().unwrap_or_default();
            let detail_text = row.get(i_detail).cloned().unwrap_or_default();
            let depth = depths.get(&parent).map(|d| d + 1).unwrap_or(0);
            depths.insert(id, depth);
            let target = detail_text
                .split_whitespace()
                .nth(1)
                .filter(|w| !matches!(w.to_uppercase().as_str(), "TEMP" | "SUBQUERY" | "TABLE"))
                .map(String::from);
            let risk = classify_risk(&detail_text, target.as_deref(), &[]);
            nodes.push(PlanNode {
                depth,
                operation: detail_text,
                target,
                cost: None,
                actual_ms: None,
                rows: None,
                detail: Vec::new(),
                risk,
            });
        }
        return if nodes.is_empty() { None } else { Some(nodes) };
    }

    // 2. MySQL tabular EXPLAIN (`select_type`, `table`, `type`, `key`, `rows`, `Extra`)
    if let (Some(i_type), Some(i_table)) = (col_idx("type"), col_idx("table")) {
        let i_sel = col_idx("select_type");
        let i_key = col_idx("key");
        let i_rows = col_idx("rows");
        let i_extra = col_idx("extra");
        let mut nodes = Vec::new();
        for (idx, row) in rows.iter().enumerate() {
            let access = row.get(i_type).cloned().unwrap_or_else(|| "TABLE".into());
            let table = row.get(i_table).cloned().filter(|s| !s.is_empty());
            let rows_est = i_rows.and_then(|i| row.get(i)).and_then(|s| parse_number_token(s));
            let mut detail = Vec::new();
            if let Some(st) = i_sel.and_then(|i| row.get(i)).filter(|s| !s.is_empty()) {
                detail.push(format!("查询类型: {st}"));
            }
            if let Some(k) = i_key.and_then(|i| row.get(i)).filter(|s| !s.is_empty()) {
                detail.push(format!("使用索引: {k}"));
            }
            if let Some(ex) = i_extra.and_then(|i| row.get(i)).filter(|s| !s.is_empty()) {
                detail.push(format!("Extra: {ex}"));
            }
            let risk = classify_risk(&access, table.as_deref(), &detail);
            nodes.push(PlanNode {
                depth: usize::from(idx > 0),
                operation: access,
                target: table,
                cost: None,
                actual_ms: None,
                rows: rows_est,
                detail,
                risk,
            });
        }
        return if nodes.is_empty() { None } else { Some(nodes) };
    }

    // 3. SQL Server SET STATISTICS PROFILE (`Rows`, `Executes`, `StmtText`, `PhysicalOp`, `EstimateRows`, `TotalSubtreeCost`)
    if let (Some(i_stmt), Some(i_phys)) = (col_idx("stmttext"), col_idx("physicalop")) {
        let i_rows = col_idx("rows");
        let i_est = col_idx("estimaterows");
        let i_cost = col_idx("totalsubtreecost");
        let i_exec = col_idx("executes");
        let mut nodes = Vec::new();
        for row in rows {
            let stmt_text = row.get(i_stmt).map(String::as_str).unwrap_or("");
            let phys = row.get(i_phys).map(|s| s.trim()).unwrap_or("");
            if phys.is_empty() && !stmt_text.contains("|--") {
                continue;
            }
            let (depth, parsed_op, target, mut detail) = parse_mssql_stmt_line(stmt_text);
            let op = if !phys.is_empty() { phys.to_string() } else { parsed_op };
            let actual_rows = i_rows.and_then(|i| row.get(i)).and_then(|s| parse_number_token(s));
            let est_rows = i_est.and_then(|i| row.get(i)).and_then(|s| parse_number_token(s));
            let cost = i_cost.and_then(|i| row.get(i)).and_then(|s| parse_number_token(s));
            if let Some(execs) = i_exec.and_then(|i| row.get(i)).map(|s| s.trim()).filter(|s| !s.is_empty() && *s != "1" && *s != "0") {
                detail.push(format!("执行次数: {execs}"));
            }
            let risk = classify_risk(&op, target.as_deref(), &detail);
            nodes.push(PlanNode {
                depth,
                operation: op,
                target,
                cost,
                actual_ms: None,
                rows: actual_rows.or(est_rows),
                detail,
                risk,
            });
        }
        return if nodes.is_empty() { None } else { Some(nodes) };
    }

    None
}

fn extract_mssql_clause(text: &str, prefix: &str) -> Option<String> {
    let start = text.find(prefix)? + prefix.len();
    let rest = &text[start..];
    let mut depth = 0usize;
    for (idx, ch) in rest.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                if depth == 0 {
                    return Some(rest[..idx].trim().to_string());
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    None
}

fn parse_mssql_stmt_line(line: &str) -> (usize, String, Option<String>, Vec<String>) {
    let marker = line.find("|--");
    let (depth, body) = match marker {
        Some(pos) => ((pos / 5).saturating_add(1), line[pos + 3..].trim()),
        None => (0, line.trim()),
    };
    let op = body.split('(').next().unwrap_or(body).trim().to_string();
    let target = extract_mssql_clause(body, "OBJECT:(").map(|obj| {
        obj.split(" AS ")
            .next()
            .unwrap_or(&obj)
            .replace('[', "")
            .replace(']', "")
            .trim()
            .to_string()
    });
    let mut detail = Vec::new();
    for (key, label) in [("SEEK:(", "索引查找"), ("WHERE:(", "过滤条件"), ("HASH:(", "哈希键"), ("ORDER BY:(", "排序键")] {
        if let Some(clause) = extract_mssql_clause(body, key) {
            detail.push(format!("{label}: {clause}"));
        }
    }
    (depth, op, target, detail)
}

fn parse_mssql_showplan_text(lines: &[String]) -> Option<Vec<PlanNode>> {
    if !lines.iter().any(|l| l.contains("|--")) {
        return None;
    }
    let mut nodes = Vec::new();
    for line in lines {
        if !line.contains("|--") {
            continue;
        }
        let (depth, op, target, detail) = parse_mssql_stmt_line(line);
        if op.is_empty() {
            continue;
        }
        let risk = classify_risk(&op, target.as_deref(), &detail);
        nodes.push(PlanNode { depth, operation: op, target, cost: None, actual_ms: None, rows: None, detail, risk });
    }
    if nodes.is_empty() { None } else { Some(nodes) }
}

fn parse_plan_lines(lines: &[String]) -> Vec<PlanNode> {
    let joined = lines.join("\n");
    if let Some(nodes) = try_parse_json_plan(&joined) {
        return nodes;
    }
    if let Some(nodes) = parse_oracle_xplan(lines) {
        return nodes;
    }
    if let Some(nodes) = parse_mssql_showplan_text(lines) {
        return nodes;
    }
    if let Some(nodes) = parse_pg_text_plan(lines) {
        return nodes;
    }
    // Generic fallback: show non-empty plan lines cleanly so user always gets readable analysis.
    lines
        .iter()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            let trimmed = l.trim().to_string();
            let risk = classify_risk(&trimmed, None, &[]);
            PlanNode { depth: 0, operation: trimmed, target: None, cost: None, actual_ms: None, rows: None, detail: Vec::new(), risk }
        })
        .collect()
}

fn format_metric(n: f64, suffix: &str) -> String {
    if n >= 100.0 || (n - n.round()).abs() < 0.005 {
        format!("{:.0}{suffix}", n)
    } else {
        format!("{:.2}{suffix}", n)
    }
}

fn handle(req: Request) -> Response {
    let only_warnings = req.options.get("onlyWarnings").and_then(Value::as_bool).unwrap_or(false);
    let raw_plan = req.options.get("rawPlan").and_then(Value::as_str).unwrap_or("").trim().to_string();
    let ctx = req.data.get("queryContext").unwrap_or(&Value::Null);
    let sql = ctx.get("sql").and_then(Value::as_str).unwrap_or("").trim().to_string();
    let dialect = ctx
        .get("dialect")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(if req.dialect.is_empty() { "sql" } else { &req.dialect })
        .to_string();

    let mut nodes: Vec<PlanNode> = Vec::new();
    if !raw_plan.is_empty() {
        let lines: Vec<String> = raw_plan.lines().map(String::from).collect();
        nodes = parse_plan_lines(&lines);
    } else if let Some(res) = ctx.get("result").and_then(Value::as_object) {
        let cols: Vec<String> = res
            .get("columns")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|c| c.get("name").and_then(Value::as_str).map(String::from)).collect())
            .unwrap_or_default();
        let rows: Vec<Vec<String>> = res
            .get("rows")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_array)
                    .map(|r| r.iter().map(cell_text).collect())
                    .collect()
            })
            .unwrap_or_default();
        if let Some(parsed) = parse_tabular_result(&cols, &rows) {
            nodes = parsed;
        } else {
            let lines: Vec<String> = rows
                .iter()
                .map(|r| r.iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join(" | "))
                .collect();
            nodes = parse_plan_lines(&lines);
        }
    }

    if nodes.is_empty() {
        return Response {
            ok: true,
            error: None,
            title: "执行计划诊断".into(),
            subtitle: Some("暂无可解析的执行计划".into()),
            views: vec![ExtView::Report {
                label: "执行计划分析".into(),
                summary: Some("请先点击工具栏「执行计划」生成结果，或在上方「粘贴外部执行计划文本」中输入 EXPLAIN 输出。".into()),
                sections: vec![],
            }],
            exports: vec![],
        };
    }

    let max_ms = nodes.iter().filter_map(|n| n.actual_ms).fold(0.0_f64, f64::max);
    let max_cost = nodes.iter().filter_map(|n| n.cost).fold(0.0_f64, f64::max);
    let max_rows = nodes.iter().filter_map(|n| n.rows).fold(0.0_f64, f64::max);

    let risk_items: Vec<ReportItem> = nodes
        .iter()
        .filter_map(|n| {
            n.risk.as_ref().map(|r| ReportItem {
                title: r.reason.clone(),
                badge: Some(r.badge.into()),
                tone: Some(r.tone.into()),
                detail: Some(r.advice.clone()),
                meta: n.target.clone(),
                share: None,
            })
        })
        .collect();

    let danger_count = risk_items.iter().filter(|i| i.tone.as_deref() == Some("danger")).count();
    let warn_count = risk_items.iter().filter(|i| i.tone.as_deref() == Some("warning")).count();

    let tree_items: Vec<ReportItem> = nodes
        .iter()
        .filter(|n| !only_warnings || n.risk.is_some())
        .map(|n| {
            let indent = if n.depth == 0 {
                String::new()
            } else {
                format!("{}└─ ", "   ".repeat(n.depth.saturating_sub(1)))
            };
            let title = match &n.target {
                Some(t) => format!("{indent}{}  ·  {t}", n.operation),
                None => format!("{indent}{}", n.operation),
            };
            let mut metas = Vec::new();
            if let Some(ms) = n.actual_ms {
                metas.push(format!("耗时 {}", format_metric(ms, " ms")));
            }
            if let Some(c) = n.cost {
                metas.push(format!("成本 {}", format_metric(c, "")));
            }
            if let Some(r) = n.rows {
                metas.push(format!("行数 {}", format_metric(r, "")));
            }
            let share = if max_ms > 0.0 {
                n.actual_ms.map(|v| (v / max_ms).clamp(0.02, 1.0))
            } else if max_cost > 0.0 {
                n.cost.map(|v| (v / max_cost).clamp(0.02, 1.0))
            } else if max_rows > 0.0 {
                n.rows.map(|v| (v / max_rows).clamp(0.02, 1.0))
            } else {
                None
            };
            ReportItem {
                title,
                badge: n.risk.as_ref().map(|r| r.badge.into()),
                tone: n.risk.as_ref().map(|r| r.tone.into()),
                detail: if n.detail.is_empty() { None } else { Some(n.detail.join(" · ")) },
                meta: if metas.is_empty() { None } else { Some(metas.join(" · ")) },
                share,
            }
        })
        .collect();

    let summary = if danger_count + warn_count == 0 {
        format!("共解析 {} 个执行节点（方言：{}），未发现明显全表扫描或临时排序风险。", nodes.len(), dialect)
    } else {
        format!(
            "共解析 {} 个执行节点（方言：{}），发现 {} 项高风险与 {} 项关注项，建议优先排查下方风险清单。",
            nodes.len(),
            dialect,
            danger_count,
            warn_count
        )
    };

    let mut md = format!("# 执行计划诊断报告\n\n- 方言：`{dialect}`\n- 节点数：{}\n- 风险统计：高风险 {danger_count} 项 · 关注 {warn_count} 项\n", nodes.len());
    if !sql.is_empty() {
        md.push_str(&format!("\n## 目标 SQL\n\n```sql\n{sql}\n```\n"));
    }
    if !risk_items.is_empty() {
        md.push_str("\n## 性能风险与优化建议\n\n");
        for r in &risk_items {
            md.push_str(&format!(
                "- **[{}]** {} — {}\n",
                r.badge.as_deref().unwrap_or("提示"),
                r.title,
                r.detail.as_deref().unwrap_or("")
            ));
        }
    }
    md.push_str("\n## 执行计划树\n\n");
    for item in &tree_items {
        let meta = item.meta.as_deref().map(|m| format!(" (`{m}`)")).unwrap_or_default();
        md.push_str(&format!("- `{}`{meta}\n", item.title));
    }

    let mut sections = Vec::new();
    if !risk_items.is_empty() {
        sections.push(ReportSection { title: format!("性能风险诊断 ({})", risk_items.len()), items: risk_items });
    }
    sections.push(ReportSection { title: format!("可视化执行计划树 ({})", tree_items.len()), items: tree_items });

    Response {
        ok: true,
        error: None,
        title: "执行计划诊断".into(),
        subtitle: Some(format!("{} 节点 · {} 风险", nodes.len(), danger_count + warn_count)),
        views: vec![
            ExtView::Report { label: "执行计划分析".into(), summary: Some(summary), sections },
            ExtView::Markdown { label: "Markdown 报告".into(), text: md.clone() },
        ],
        exports: vec![ExtExport {
            label: "导出诊断报告 (.md)…".into(),
            file_name: "explain-report.md".into(),
            ext: "md".into(),
            content: md,
        }],
    }
}

fn main() {
    let mut input = String::new();
    if let Err(e) = io::stdin().read_to_string(&mut input) {
        let _ = writeln!(io::stderr(), "read stdin: {e}");
        std::process::exit(1);
    }
    let req: Request = match serde_json::from_str(&input) {
        Ok(r) => r,
        Err(e) => {
            let err = Response {
                ok: false,
                error: Some(format!("请求 JSON 无效：{e}")),
                title: "执行计划诊断".into(),
                subtitle: None,
                views: vec![],
                exports: vec![],
            };
            println!("{}", serde_json::to_string(&err).unwrap());
            return;
        }
    };
    let resp = handle(req);
    let out = serde_json::to_string(&resp).expect("serialize response");
    let _ = io::stdout().write_all(out.as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_postgres_json_and_text_plans_with_seq_scan_warning() {
        let pg_json = json!([{
            "Plan": {
                "Node Type": "Sort",
                "Total Cost": 120.5,
                "Actual Total Time": 14.2,
                "Actual Rows": 500,
                "Sort Key": ["created_at DESC"],
                "Plans": [{
                    "Node Type": "Seq Scan",
                    "Relation Name": "orders",
                    "Total Cost": 88.0,
                    "Actual Total Time": 10.5,
                    "Actual Rows": 500,
                    "Filter": "(status = 'NEW')"
                }]
            }
        }])
        .to_string();
        let nodes = try_parse_json_plan(&pg_json).unwrap();
        assert_eq!(nodes.len(), 2);
        assert_eq!(nodes[0].depth, 0);
        assert_eq!(nodes[1].depth, 1);
        assert_eq!(nodes[1].risk.as_ref().unwrap().badge, "全表扫描");

        let pg_text = vec![
            "Sort  (cost=120.50..121.75 rows=500 width=48) (actual time=12.0..14.2 rows=500 loops=1)".into(),
            "  Sort Key: created_at DESC".into(),
            "  ->  Seq Scan on orders  (cost=0.00..88.00 rows=500 width=48) (actual time=0.02..10.5 rows=500 loops=1)".into(),
            "        Filter: (status = 'NEW')".into(),
        ];
        let t_nodes = parse_pg_text_plan(&pg_text).unwrap();
        assert_eq!(t_nodes.len(), 2);
        assert_eq!(t_nodes[1].target.as_deref(), Some("orders"));
        assert_eq!(t_nodes[1].risk.as_ref().unwrap().tone, "danger");
    }

    #[test]
    fn parses_oracle_dbms_xplan_hierarchy_and_flags_full_scan() {
        let lines: Vec<String> = [
            "Plan hash value: 123456",
            "---------------------------------------------------------------------------",
            "| Id  | Operation          | Name      | Rows  | Bytes | Cost (%CPU)| Time|",
            "---------------------------------------------------------------------------",
            "|   0 | SELECT STATEMENT   |           |   100 |  4200 |    15   (7)| 00:01|",
            "|   1 |  SORT ORDER BY     |           |   100 |  4200 |    15   (7)| 00:01|",
            "|*  2 |   TABLE ACCESS FULL| EMPLOYEES |   100 |  4200 |    14   (0)| 00:01|",
            "---------------------------------------------------------------------------",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        let nodes = parse_oracle_xplan(&lines).unwrap();
        assert_eq!(nodes.len(), 3);
        assert!(nodes[2].depth > nodes[1].depth);
        assert_eq!(nodes[2].target.as_deref(), Some("EMPLOYEES"));
        assert_eq!(nodes[2].risk.as_ref().unwrap().badge, "全表扫描");
    }

    #[test]
    fn parses_mysql_and_sqlite_tabular_explain_results() {
        let mysql_nodes = parse_tabular_result(
            &["id".into(), "select_type".into(), "table".into(), "type".into(), "rows".into(), "Extra".into()],
            &[vec!["1".into(), "SIMPLE".into(), "users".into(), "ALL".into(), "12000".into(), "Using where; Using filesort".into()]],
        )
        .unwrap();
        assert_eq!(mysql_nodes.len(), 1);
        assert_eq!(mysql_nodes[0].risk.as_ref().unwrap().badge, "全表扫描");

        let sqlite_nodes = parse_tabular_result(
            &["id".into(), "parent".into(), "notused".into(), "detail".into()],
            &[
                vec!["2".into(), "0".into(), "0".into(), "SCAN orders".into()],
                vec!["8".into(), "0".into(), "0".into(), "USE TEMP B-TREE FOR ORDER BY".into()],
            ],
        )
        .unwrap();
        assert_eq!(sqlite_nodes.len(), 2);
        assert_eq!(sqlite_nodes[0].risk.as_ref().unwrap().badge, "全表扫描");
        assert_eq!(sqlite_nodes[1].risk.as_ref().unwrap().badge, "临时排序/临时表");
    }

    #[test]
    fn parses_mssql_showplan_text_and_statistics_profile() {
        let showplan: Vec<String> = [
            "  |--Hash Match(Inner Join, HASH:([d].[id])=([e].[dept_id]))",
            "       |--Clustered Index Scan(OBJECT:([app].[dbo].[departments].[PK_dept] AS [d]))",
            "       |--Table Scan(OBJECT:([app].[dbo].[employees] AS [e]), WHERE:([e].[salary]>(5000)))",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        let nodes = parse_mssql_showplan_text(&showplan).unwrap();
        assert_eq!(nodes.len(), 3);
        assert!(nodes[1].depth > nodes[0].depth);
        assert_eq!(nodes[2].operation, "Table Scan");
        assert_eq!(nodes[2].target.as_deref(), Some("app.dbo.employees"));
        assert_eq!(nodes[2].risk.as_ref().unwrap().badge, "全表扫描");

        let profile = parse_tabular_result(
            &["Rows".into(), "Executes".into(), "StmtText".into(), "PhysicalOp".into(), "EstimateRows".into(), "TotalSubtreeCost".into()],
            &[vec![
                "500".into(),
                "1".into(),
                "  |--Table Scan(OBJECT:([dbo].[orders]))".into(),
                "Table Scan".into(),
                "480".into(),
                "0.15".into(),
            ]],
        )
        .unwrap();
        assert_eq!(profile.len(), 1);
        assert_eq!(profile[0].rows, Some(500.0));
        assert_eq!(profile[0].cost, Some(0.15));
        assert_eq!(profile[0].risk.as_ref().unwrap().badge, "全表扫描");
    }
}
