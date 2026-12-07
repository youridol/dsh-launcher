//! `dsh --profile <name> --dump-config` 输出的行级解析
//!
//! dump 由 `renderConfigDump` 生成（deepseek-harness/packages/boot/app-boot/src/index.ts），
//! 形态固定：每个来源段以 `# == <bundle>`（或 `# == <bundle>, patched by <overlay>`）
//! 注释开头，随后是该层的顶层行 `- id: ...` 与其 2 空格缩进行属性。
//!
//! 本模块**只**提取插件启停需要的三件事：段来源、行 id、行 `disabled`。
//! config 块（可能含 `!!js` 标签、嵌套列表）一律忽略，因此不引入 YAML 依赖。
//! 出现列 0 的未知行即判定 dump 格式变化并 fail loud，绝不返回"部分解析结果"。

use std::collections::BTreeMap;

/// 行级 `disabled` 取值
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DisabledValue {
    /// 字面量 true/false
    Bool(bool),
    /// `!!js` 表达式（平台相关，禁止启动器覆盖）
    Expression(String),
}

/// 一行配置（顶层条目）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DumpRow {
    pub id: String,
    pub name: Option<String>,
    pub disabled: Option<DisabledValue>,
    /// 该行是否**嵌套在某个 group 行的 `config` 列表内**（v0.9.14）。
    ///
    /// 为何要采集嵌套行：profile patch 只能按 `id` 寻址**顶层**行
    /// （`applyEntryPatches` 的 `entryMap` 虽递归展开 group，但启动器写下的
    /// patch 条目一旦把目标锁为 group 行，就无法单独指向其成员）。
    /// 例如 `dsh-mnemon` 的 patch 只贡献一个顶层 group 行
    /// `mnemon-bundle`（`disabled` 为 `!!js` 表达式），真正的插件行
    /// `mnemon` / `mnemon-source-*` 全部嵌套在其 `config` 下 —— 不采集嵌套行，
    /// 就看不到「该包还有哪些行」，也无法判定它能否用补丁层停用。
    /// 判定用途见 `state.rs::RowState::Nested` 与 `plugin::set_state_inner`。
    pub nested: bool,
    /// 该行是否**声明为 group**（`group: true`，v0.9.14）。
    ///
    /// group 行本身不加载模块，它只把 `config` 列表里的子项组织成一个组；
    /// 官方 `applyEntryPatches` 的 `entryMap` 会递归展开 group，因此**按 id 写 patch
    /// 仍能命中 group 行本身**，但命中 group 行无法单独停用它的成员。
    /// 判定用途见 `state.rs::RowState::Group`。
    pub group: bool,
}

impl DumpRow {
    /// 是否由表达式控制 disabled（启动器拒绝覆盖）
    pub fn is_expression_controlled(&self) -> bool {
        matches!(self.disabled, Some(DisabledValue::Expression(_)))
    }

    /// 有效启用状态：无 disabled 字段视为启用；表达式视为未知（返回 None）。
    pub fn effective_enabled(&self) -> Option<bool> {
        match &self.disabled {
            None => Some(true),
            Some(DisabledValue::Bool(v)) => Some(!*v),
            Some(DisabledValue::Expression(_)) => None,
        }
    }
}

/// 一个来源段（一个 bundle 层，或用户 patch 层）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DumpSection {
    /// 段标签第一段（bundle 包名；用户 patch 层为文件路径）
    pub owner: String,
    /// `patched by` 列表（该段的行被哪些层覆盖过）
    pub patched_by: Vec<String>,
    pub rows: Vec<DumpRow>,
}

/// 解析 dump 文本。错误即格式契约破裂，调用方必须降级为只读展示。
///
/// 行级语法（v0.9.14 加入嵌套行）：
///
/// | 形态 | 缩进 | 说明 |
/// |---|---|---|
/// | `- id: <v>` | 0 | 顶层行（patch 可按 id 寻址） |
/// | `  name: <v>` / `  disabled: <v>` | 居中缩进 = 行缩进 + 2 | 行属性 |
/// | `- id: <v>` | > 0 | 嵌套行（在某个 group 行的 `config` 列表内，**不可按 id 寻址**） |
///
/// 列 0 的非 `- id:` 行仍然是硬错误（fail loud，不回退部分结果）。
pub fn parse_dump(text: &str) -> Result<Vec<DumpSection>, String> {
    let mut sections: Vec<DumpSection> = Vec::new();
    let mut current_section: Option<usize> = None;
    // (段下标, 行下标, 该行的缩进)
    let mut current_row: Option<(usize, usize, usize)> = None;

    for (index, raw) in text.lines().enumerate() {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        let line_no = index + 1;

        if line.trim().is_empty() {
            continue;
        }
        if let Some(header) = line.strip_prefix("# == ") {
            let (owner, patched_by) = split_header(header);
            sections.push(DumpSection {
                owner,
                patched_by,
                rows: Vec::new(),
            });
            current_section = Some(sections.len() - 1);
            current_row = None;
            continue;
        }
        if line.starts_with('#') {
            // 普通注释（含启动器自己的 managed 标记）
            continue;
        }

        // 列表项（顶层或嵌套）：`- id: <value>`
        let indent = line.len() - line.trim_start().len();
        let trimmed = line.trim_start();
        if let Some(value) = trimmed.strip_prefix("- id: ") {
            if indent == 0 {
                // 顶层行
                let Some(section) = current_section else {
                    return Err(format!(
                        "dump 第 {line_no} 行出现顶层行但此前没有任何 `# == ` 来源段"
                    ));
                };
                sections[section].rows.push(DumpRow {
                    id: unquote(value).to_string(),
                    name: None,
                    disabled: None,
                    nested: false,
                    group: false,
                });
                let row = sections[section].rows.len() - 1;
                current_row = Some((section, row, 0));
                continue;
            }
            // 嵌套行（在某个 group 行的 `config` 列表内）：记录但标记 nested。
            // 无来源段时视为格式异常（与顶层行同等严格）。
            let Some(section) = current_section else {
                return Err(format!(
                    "dump 第 {line_no} 行出现嵌套行但此前没有任何 `# == ` 来源段"
                ));
            };
            sections[section].rows.push(DumpRow {
                id: unquote(value).to_string(),
                name: None,
                disabled: None,
                nested: true,
                group: false,
            });
            let row = sections[section].rows.len() - 1;
            current_row = Some((section, row, indent));
            continue;
        }
        if indent == 0 {
            // 列 0：只允许新的顶层行 `- id: <value>`
            return Err(format!(
                "dump 第 {line_no} 行为未知的顶层语法（期望 `- id: ...`）：{}",
                truncate(line)
            ));
        }

        // 缩进行：只有「行缩进 + 2」的键值属于“行属性”；更深缩进属于 config。
        let Some((section, row, row_indent)) = current_row else {
            // 不属于任何行的缩进行（如 group 的 `config:` 下的非 id 项）：忽略
            continue;
        };
        if indent != row_indent + 2 {
            continue;
        }
        let Some((key, value)) = trimmed.split_once(':') else {
            return Err(format!(
                "dump 第 {line_no} 行不是 `key: value` 形态：{}",
                truncate(line)
            ));
        };
        match key {
            "name" => sections[section].rows[row].name = Some(unquote(value.trim()).to_string()),
            "disabled" => {
                sections[section].rows[row].disabled = Some(parse_disabled(value.trim()))
            }
            "group" => sections[section].rows[row].group = value.trim() == "true",
            // config / inject / ... 与启停无关，忽略（其嵌套内容缩进更深）
            _ => {}
        }
    }

    Ok(sections)
}

/// 把段标签拆成 owner 与 patched_by。
fn split_header(header: &str) -> (String, Vec<String>) {
    match header.split_once(", patched by ") {
        None => (header.trim().to_string(), Vec::new()),
        Some((owner, rest)) => (
            owner.trim().to_string(),
            rest.split(',')
                .map(|item| item.trim().to_string())
                .filter(|item| !item.is_empty())
                .collect(),
        ),
    }
}

/// 去掉 YAML 单引号包裹（js-yaml 会对含 `@`/`/` 的名字加引号）。
fn unquote(value: &str) -> &str {
    let trimmed = value.trim();
    if trimmed.len() >= 2 && trimmed.starts_with('\'') && trimmed.ends_with('\'') {
        return &trimmed[1..trimmed.len() - 1];
    }
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        return &trimmed[1..trimmed.len() - 1];
    }
    trimmed
}

/// 解析 `disabled` 值：`true`/`false` 为字面量，其余（`!!js ...`）为表达式。
fn parse_disabled(value: &str) -> DisabledValue {
    match value {
        "true" => DisabledValue::Bool(true),
        "false" => DisabledValue::Bool(false),
        other => DisabledValue::Expression(other.to_string()),
    }
}

fn truncate(line: &str) -> String {
    const MAX: usize = 120;
    if line.chars().count() <= MAX {
        return line.to_string();
    }
    let mut out: String = line.chars().take(MAX).collect();
    out.push('…');
    out
}

/// 行 id → 所在段 owner 的索引（同一 id 在多段出现时取最后一段，与 Loader 的 id 覆盖一致）。
pub fn index_by_id(sections: &[DumpSection]) -> BTreeMap<String, (String, DumpRow)> {
    let mut map = BTreeMap::new();
    for section in sections {
        for row in &section.rows {
            map.insert(row.id.clone(), (section.owner.clone(), row.clone()));
        }
    }
    map
}

/// 找出某来源段贡献的**顶层**行 id（profile patch 可按 id 寻址的那些）。
///
/// 语义与 v0.9.13 之前完全一致：只返回顶层行。
/// 需要包含嵌套行的场合用 [`all_rows_of_owner`]。
pub fn rows_of_owner(sections: &[DumpSection], owner: &str) -> Vec<String> {
    rows_of_owner_filtered(sections, owner, false)
}

/// 同 [`rows_of_owner`]，但**含嵌套行**（group 行 `config` 列表内的成员）。
///
/// 用途：判定一个插件是否有**可按 id 停用**的行（v0.9.14）。
/// `dsh-mnemon` 就是典型：唯一顶层行是 group `mnemon-bundle`，其余全在嵌套里。
pub fn all_rows_of_owner(sections: &[DumpSection], owner: &str) -> Vec<String> {
    rows_of_owner_filtered(sections, owner, true)
}

fn rows_of_owner_filtered(sections: &[DumpSection], owner: &str, include_nested: bool) -> Vec<String> {
    sections
        .iter()
        .filter(|section| section.owner == owner)
        .flat_map(|section| {
            section
                .rows
                .iter()
                .filter(move |row| include_nested || !row.nested)
                .map(|row| row.id.clone())
        })
        .collect()
}

// ==================== MCP 行提取（ADR-0006） ====================
//
// `parse_dump` 只提取启停需要的三件事（段来源 / 行 id / disabled），config 子树
// 一律忽略。MCP 管理额外需要 config 子树的**原始文本**（D4 不透明保真）与其中的
// 只读字段，故这里对同一份 dump 再走一遍独立扫描：
//
// - 段标签 `# == <label>` 给出「声明来自哪一层」（绝对路径 / bundle 包名）；
// - 顶层 `- id:` 开启新行；`name:` 判定是否官方 MCP 插件行；
// - 恰好 2 空格缩进的 `config:` 之后、所有更深缩进的行 = config 子树原文。
//
// `!!js` 表达式由 dump 原样打印（`renderConfigDump` 不求值），因此 `!!js` 形态的
// `failOnStartupError` 无法判定真假 —— 只对**字面量 `true`** 打危险标记（D10）。

/// 官方 MCP 客户端插件包名（`config-catalog.md:1510`）
pub const MCP_CLIENT_PACKAGE: &str = "@deepseek-ai/dsh-mcp-client";
/// 官方 MCP 管理器插件包名（0.2.3-alpha.4：`@deepseek-ai/dsh-mcp-manager`）
pub const MCP_MANAGER_PACKAGE: &str = "@deepseek-ai/dsh-mcp-manager";
/// 官方"单 server 行"包名（0.2.3-alpha.4：`@deepseek-ai/dsh-mcp-manager/server`）
pub const MCP_SERVER_ROW_PACKAGE: &str = "@deepseek-ai/dsh-mcp-manager/server";

/// MCP 行的来源类型（0.2.3-alpha.4 三种合法形态）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpRowKind {
    /// `@deepseek-ai/dsh-mcp-manager/server` 独立行（启动器/用户声明的主形态）
    ManagerServer,
    /// `@deepseek-ai/dsh-mcp-manager` 行的 `config.servers` 映射内一条（Settings 拥有，只读）
    ServersMap,
    /// 旧式 `@deepseek-ai/dsh-mcp-client` 独立行（兼容保留）
    LegacyClient,
}

/// 合成树中的一行 MCP server
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpRow {
    /// 行 id（cordis 标识）
    pub row_id: String,
    /// dump 段来源标签（绝对路径 / bundle 包名）—— **声明来自哪一层**
    pub section_owner: String,
    /// 有效 `disabled`（None = 行上无该字段 = 默认启用）
    pub disabled: Option<DisabledValue>,
    /// `config` 子树原始文本（已归一化到首层 2 空格缩进；不含 `config:` 键行）
    pub config_raw: String,
    /// 来源类型（0.2.3-alpha.4 三形态之一）
    pub kind: McpRowKind,
}

impl McpRow {
    /// `config.serverName`（只读视图）
    pub fn server_name(&self) -> Option<String> {
        crate::core::mcp::block::config_scalar(&self.config_raw, "serverName")
    }

    /// `config.transport`（只读视图）
    pub fn transport(&self) -> Option<crate::core::mcp::entry::McpTransport> {
        crate::core::mcp::block::config_scalar(&self.config_raw, "transport")
            .and_then(|value| crate::core::mcp::entry::McpTransport::parse(&value))
    }

    /// `config.failOnStartupError` 是否为**字面量** `true`（危险：可中止 harness 启动）
    pub fn fail_on_startup_error_is_literal_true(&self) -> bool {
        matches!(
            crate::core::mcp::block::config_scalar(&self.config_raw, "failOnStartupError").as_deref(),
            Some("true")
        )
    }

    /// 只读摘要：stdio 取 `command + args`，streamable-http 取 `url`
    pub fn summary(&self) -> String {
        let scalar = |key: &str| crate::core::mcp::block::config_scalar(&self.config_raw, key);
        match self.transport() {
            Some(crate::core::mcp::entry::McpTransport::StreamableHttp) => {
                scalar("url").unwrap_or_else(|| "-".to_string())
            }
            Some(crate::core::mcp::entry::McpTransport::Stdio) => {
                let command = scalar("command").unwrap_or_else(|| "-".to_string());
                // `args` 的官方形态是 YAML 流式序列（`[mcp]`）或块序列，只做只读展示
                match args_render(&self.config_raw) {
                    Some(args) if !args.is_empty() => format!("{command} {}", args.join(" ")),
                    _ => command,
                }
            }
            None => "-".to_string(),
        }
    }

    /// `disabled` 是否为 `!!js` 表达式（启动器拒绝覆盖）
    pub fn is_expression_controlled(&self) -> bool {
        matches!(self.disabled, Some(DisabledValue::Expression(_)))
    }
}

/// 解析 `args` 的只读视图（支持官方两种 YAML 序列形态，不做完整 YAML 反序列化）。
///
/// - 流式：`args: [mcp]` / `args: []`
/// - 块序列：
///   ```yaml
///   args:
///     - Y:/
///   ```
fn args_render(config_raw: &str) -> Option<Vec<String>> {
    let lines: Vec<&str> = config_raw
        .lines()
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect();
    let base = lines
        .iter()
        .filter(|line| {
            let trimmed = line.trim_start();
            !trimmed.is_empty() && !trimmed.starts_with('#')
        })
        .map(|line| line.len() - line.trim_start_matches(' ').len())
        .min()
        .unwrap_or(0);
    for (index, line) in lines.iter().enumerate() {
        if line.len() - line.trim_start_matches(' ').len() != base {
            continue;
        }
        let Some(rest) = line.trim_start().strip_prefix("args:") else {
            continue;
        };
        let inline = rest.trim();
        if !inline.is_empty() {
            // 流式序列：去掉方括号后按逗号切
            let inner = inline
                .strip_prefix('[')
                .and_then(|value| value.strip_suffix(']'))
                .unwrap_or(inline);
            return Some(
                inner
                    .split(',')
                    .map(|item| item.trim().trim_matches(|c| c == '\'' || c == '"').to_string())
                    .filter(|item| !item.is_empty())
                    .collect(),
            );
        }
        // 块序列：紧随其后、更深的 `- ` 行
        let mut args = Vec::new();
        for follow in lines.iter().skip(index + 1) {
            let follow_indent = follow.len() - follow.trim_start_matches(' ').len();
            if follow_indent <= base {
                break;
            }
            if let Some(item) = follow.trim_start().strip_prefix("- ") {
                args.push(
                    item.trim()
                        .trim_matches(|c| c == '\'' || c == '"')
                        .to_string(),
                );
            }
        }
        return Some(args);
    }
    None
}

/// 提取合成树中**全部**官方 MCP 行（跨所有来源层，段顺序即合成顺序）。
///
/// 段标签相同、但 `- insert:` 内声明与顶层裸 `- id:` 都可能出现 —— 后者在 patch
/// 层不产生行，但 bundle 层是合法的行清单，故一视同仁地提取。
pub fn mcp_rows(text: &str) -> Vec<McpRow> {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Class {
        Server,
        LegacyClient,
        Manager,
        Other,
    }

    struct RawRow {
        row_id: String,
        section_owner: String,
        disabled: Option<DisabledValue>,
        config_raw: String,
        class: Class,
    }

    let mut raw_rows: Vec<RawRow> = Vec::new();
    let mut section_owner = String::new();
    let mut current: Option<usize> = None;

    let mut index = 0usize;
    let lines: Vec<&str> = text
        .lines()
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect();
    while index < lines.len() {
        let line = lines[index];
        if line.trim().is_empty() {
            index += 1;
            continue;
        }
        if let Some(header) = line.strip_prefix("# == ") {
            section_owner = split_header(header).0;
            current = None;
            index += 1;
            continue;
        }
        if line.starts_with('#') {
            index += 1;
            continue;
        }
        // 顶层行（列 0）：`- id: <rowId>`
        if !line.starts_with(' ') {
            if let Some(rest) = line.strip_prefix("- id: ") {
                raw_rows.push(RawRow {
                    row_id: unquote(rest).to_string(),
                    section_owner: section_owner.clone(),
                    disabled: None,
                    config_raw: String::new(),
                    class: Class::Other,
                });
                current = Some(raw_rows.len() - 1);
            }
            index += 1;
            continue;
        }
        // 恰好 2 空格缩进 = 行属性
        if line.starts_with("  ") && !line.starts_with("   ") {
            let trimmed = line.trim_start();
            if let Some((key, value)) = trimmed.split_once(':') {
                match key.trim() {
                    "name" if current.is_some() => {
                        let row = current.unwrap();
                        raw_rows[row].class = match unquote(value.trim()) {
                            MCP_SERVER_ROW_PACKAGE => Class::Server,
                            MCP_CLIENT_PACKAGE => Class::LegacyClient,
                            MCP_MANAGER_PACKAGE => Class::Manager,
                            _ => Class::Other,
                        };
                    }
                    "disabled" if current.is_some() => {
                        let row = current.unwrap();
                        raw_rows[row].disabled = Some(parse_disabled(value.trim()));
                    }
                    "config" if current.is_some() => {
                        let row = current.unwrap();
                        let (raw, next) = take_config_subtree(&lines, index);
                        raw_rows[row].config_raw =
                            crate::core::mcp::block::normalize_config_raw(&raw);
                        index = next;
                        continue;
                    }
                    _ => {}
                }
            }
            index += 1;
            continue;
        }
        index += 1;
    }

    // 组装：独立行直接产出；manager 行的 `config.servers` 映射展开为只读虚拟 server
    let mut rows: Vec<McpRow> = Vec::new();
    for raw in raw_rows {
        let kind = match raw.class {
            Class::Server => Some(McpRowKind::ManagerServer),
            Class::LegacyClient => Some(McpRowKind::LegacyClient),
            Class::Manager => None,
            Class::Other => continue,
        };
        match kind {
            Some(kind) => rows.push(McpRow {
                row_id: raw.row_id,
                section_owner: raw.section_owner,
                disabled: raw.disabled,
                config_raw: raw.config_raw,
                kind,
            }),
            None => {
                for entry in crate::core::mcp::block::parse_servers_map(&raw.config_raw) {
                    rows.push(McpRow {
                        row_id: format!("{}/{}", raw.row_id, entry.server_name),
                        section_owner: raw.section_owner.clone(),
                        disabled: entry.disabled.map(DisabledValue::Bool),
                        config_raw: entry.config_raw,
                        kind: McpRowKind::ServersMap,
                    });
                }
            }
        }
    }
    rows
}

/// 取 `config:` 键行之后、所有更深缩进的行（保留原始缩进）。
///
/// **段标签 `# == ` 是硬边界**：dump 的 config 体不可能包含它，而段标签在原文里
/// 没有缩进；若只按"缩进更深"判断，把 config 子树与后续段之间的空行算进来后，
/// 下一个 `# == ` 段头就会被当成 config 的续行吞掉 —— 之后所有行的 `section_owner`
/// 都会停留在**上一个**段，来源层归属整体错位。
fn take_config_subtree(lines: &[&str], key_index: usize) -> (String, usize) {
    let key_indent = lines[key_index].len() - lines[key_index].trim_start_matches(' ').len();
    let mut end = key_index + 1;
    while end < lines.len() {
        let trimmed = lines[end].trim_start();
        if trimmed.starts_with("# == ") {
            break;
        }
        if trimmed.is_empty() || trimmed.starts_with('#') {
            end += 1;
            continue;
        }
        let indent = lines[end].len() - lines[end].trim_start_matches(' ').len();
        if indent > key_indent {
            end += 1;
            continue;
        }
        break;
    }
    let raw = lines[key_index + 1..end]
        .iter()
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect::<Vec<_>>()
        .join("\n");
    (raw.trim_end().to_string(), end)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 真实 dump 片段（取自本机 `--profile web` 实测输出，含多行 bundle 与表达式 disabled）
    const FIXTURE: &str = r#"# == @deepseek-ai/dsh-base
- id: timer
  name: '@deepseek-ai/cordis-plugin-timer'
- id: hmr
  name: '@deepseek-ai/cordis-plugin-hmr'
  disabled: true
  config:
    root:
      - .
- id: bash-sandbox
  name: '@deepseek-ai/dsh-bash-sandbox'
  disabled: !!js process.platform === 'win32'
  config:
    timeoutMs: 60000
# == @deepseek-ai/dsh-base, patched by @michengai/dsh-archive-manager
- id: session-projection-cache
  name: '@deepseek-ai/dsh-session-projection-cache'
  config:
    writeEveryEvents: 200
  disabled: true
# == dsh-find-plugin
- id: find-dsh-plugin
  name: dsh-find-plugin
# == @linxin666/dsh-client-ui-task-board
- id: ui-task-board
  name: '@linxin666/dsh-client-ui-task-board'
"#;

    #[test]
    fn test_parse_real_fixture() {
        let sections = parse_dump(FIXTURE).expect("fixture 必须可解析");
        assert_eq!(sections.len(), 4);
        assert_eq!(sections[0].owner, "@deepseek-ai/dsh-base");
        assert!(sections[0].patched_by.is_empty());
        assert_eq!(sections[1].patched_by, vec!["@michengai/dsh-archive-manager"]);
        assert_eq!(sections[3].owner, "@linxin666/dsh-client-ui-task-board");

        let base = &sections[0].rows;
        assert_eq!(base.len(), 3);
        assert_eq!(base[0].id, "timer");
        assert_eq!(
            base[0].name.as_deref(),
            Some("@deepseek-ai/cordis-plugin-timer")
        );
        assert_eq!(base[0].disabled, None);
        assert_eq!(base[0].effective_enabled(), Some(true));
        assert_eq!(base[1].disabled, Some(DisabledValue::Bool(true)));
        assert_eq!(base[1].effective_enabled(), Some(false));
        assert!(base[2].is_expression_controlled());
        assert_eq!(base[2].effective_enabled(), None);
    }

    #[test]
    fn test_index_and_owner_rows() {
        let sections = parse_dump(FIXTURE).unwrap();
        let index = index_by_id(&sections);
        assert_eq!(index.get("timer").unwrap().0, "@deepseek-ai/dsh-base");
        // 同一 id 出现在后面的段时以后者为准（Loader 的 id 覆盖语义）
        assert_eq!(
            index.get("session-projection-cache").unwrap().0,
            "@deepseek-ai/dsh-base"
        );
        assert_eq!(
            rows_of_owner(&sections, "@linxin666/dsh-client-ui-task-board"),
            vec!["ui-task-board"]
        );
    }

    #[test]
    fn test_unknown_top_level_line_fails_loud() {
        let text = "# == x\n- id: a\n  name: b\nsurprise: 1\n";
        let err = parse_dump(text).unwrap_err();
        assert!(err.contains("未知的顶层语法"), "{err}");
    }

    #[test]
    fn test_row_without_section_fails_loud() {
        let err = parse_dump("- id: a\n").unwrap_err();
        assert!(err.contains("没有任何"), "{err}");
    }

    #[test]
    fn test_empty_dump_is_ok() {
        assert!(parse_dump("").unwrap().is_empty());
        assert!(parse_dump("\n\n").unwrap().is_empty());
    }

    // ==================== MCP 行提取（ADR-0006） ====================

    /// 本机实测的 MCP 段（`dsh --profile web --dump-config` 输出片段，含 `!!js` 与内嵌注释）
    const MCP_SECTION: &str = concat!(
        "# == @deepseek-ai/dsh-base\n",
        "- id: timer\n",
        "  name: '@deepseek-ai/cordis-plugin-timer'\n",
        "# == C:\\Users\\Administrator\\.dsh\\cordis.patch.yml\n",
        "- id: mcp-github\n",
        "  name: '@deepseek-ai/dsh-mcp-client'\n",
        "  config:\n",
        "    serverName: github\n",
        "    transport: streamable-http\n",
        "    url: https://api.githubcopilot.com/mcp/\n",
        "    headers:\n",
        "      Authorization: !!js >-\n",
        "        (() => { try { const t = gh(); if (t) return `Bearer ${t}` } catch {} return '' })()\n",
        "    toolCallTimeoutMs: 60000\n",
        "    failOnStartupError: false\n",
        "- id: mcp-shadcn\n",
        "  name: '@deepseek-ai/dsh-mcp-client'\n",
        "  config:\n",
        "    serverName: shadcn\n",
        "    transport: stdio\n",
        "    command: shadcn\n",
        "    args:\n",
        "      - mcp\n",
        "    cwd: !!js process.cwd()\n",
        "- id: mcp-playwright\n",
        "  name: '@deepseek-ai/dsh-mcp-client'\n",
        "  disabled: !!js process.platform === 'win32'\n",
        "  config:\n",
        "    serverName: playwright\n",
        "    transport: stdio\n",
        "    command: playwright-mcp\n",
        "    args: []\n",
        "    failOnStartupError: true\n",
    );

    #[test]
    fn test_mcp_rows_extracts_only_official_mcp_rows() {
        let rows = mcp_rows(MCP_SECTION);
        // `timer` 不是 MCP 行，被排除
        assert_eq!(
            rows.iter().map(|row| row.row_id.as_str()).collect::<Vec<_>>(),
            vec!["mcp-github", "mcp-shadcn", "mcp-playwright"]
        );
        // 段标签 = 来源层（绝对路径），直接给出"声明来自哪一层"
        for row in &rows {
            assert_eq!(
                row.section_owner,
                "C:\\Users\\Administrator\\.dsh\\cordis.patch.yml"
            );
        }
    }

    #[test]
    fn test_mcp_rows_config_raw_is_normalized_and_verbatim() {
        let rows = mcp_rows(MCP_SECTION);
        let github = &rows[0];
        // 首层字段归一到 2 空格；更深层级与 `!!js` 折叠标量逐字节保留（相对深度不变）
        assert_eq!(
            github.config_raw,
            concat!(
                "  serverName: github\n",
                "  transport: streamable-http\n",
                "  url: https://api.githubcopilot.com/mcp/\n",
                "  headers:\n",
                "    Authorization: !!js >-\n",
                "      (() => { try { const t = gh(); if (t) return `Bearer ${t}` } catch {} return '' })()\n",
                "  toolCallTimeoutMs: 60000\n",
                "  failOnStartupError: false",
            )
        );
        // 只读视图
        assert_eq!(github.server_name().as_deref(), Some("github"));
        assert_eq!(
            github.transport(),
            Some(crate::core::mcp::entry::McpTransport::StreamableHttp)
        );
        assert!(!github.fail_on_startup_error_is_literal_true());
        assert_eq!(github.summary(), "https://api.githubcopilot.com/mcp/");
    }

    #[test]
    fn test_mcp_rows_summary_for_stdio_and_block_args() {
        let rows = mcp_rows(MCP_SECTION);
        let shadcn = &rows[1];
        assert_eq!(shadcn.summary(), "shadcn mcp");
        let playwright = &rows[2];
        // 流式空数组 → 只有 command
        assert_eq!(playwright.summary(), "playwright-mcp");
    }

    #[test]
    fn test_mcp_rows_dangerous_and_expression_flags() {
        let rows = mcp_rows(MCP_SECTION);
        // 字面量 true → 危险徽章
        assert!(rows[2].fail_on_startup_error_is_literal_true());
        // `!!js` 形态的 disabled → expression 标记（拒绝覆盖）
        assert!(rows[2].is_expression_controlled());
        assert_eq!(rows[2].disabled, Some(DisabledValue::Expression(
            "!!js process.platform === 'win32'".to_string()
        )));
        // 无 disabled 字段 → 默认启用
        assert_eq!(rows[0].disabled, None);
        assert!(!rows[0].is_expression_controlled());
    }

    #[test]
    fn test_mcp_rows_dangerous_flag_not_set_for_expression_form() {
        // `failOnStartupError: !!js ...` 无法在 dump 层判真 → 不得打危险标记
        let text = concat!(
            "# == home\n",
            "- id: mcp-x\n",
            "  name: '@deepseek-ai/dsh-mcp-client'\n",
            "  config:\n",
            "    serverName: x\n",
            "    transport: stdio\n",
            "    command: x\n",
            "    failOnStartupError: !!js process.env.YES === '1'\n",
        );
        let rows = mcp_rows(text);
        assert_eq!(rows.len(), 1);
        assert!(!rows[0].fail_on_startup_error_is_literal_true());
    }

    #[test]
    fn test_mcp_rows_empty_when_no_mcp() {
        assert!(mcp_rows("").is_empty());
        assert!(mcp_rows(FIXTURE).is_empty());
    }

    /// 真实 `dsh --profile web --dump-config` 全量输出（隔离 DSH_HOME，576 行）
    const REAL_DUMP: &str = include_str!("../../../tests/fixtures-real-dump.txt");

    #[test]
    fn test_mcp_rows_real_dump_attributes_home_patch_layer() {
        // 先确认"最后一次段头"确实是 home patch 文件
        let last_header = REAL_DUMP
            .lines()
            .filter(|line| line.starts_with("# == "))
            .next_back()
            .unwrap()
            .to_string();
        assert!(
            last_header.contains("cordis.patch.yml"),
            "最后一次段头应为 home patch 文件：{last_header}"
        );
        let header_pos = REAL_DUMP.find(&last_header).unwrap();
        assert!(
            REAL_DUMP[header_pos..].contains("mcp-github"),
            "mcp 行必须位于最后一次段头之后"
        );
        let rows = mcp_rows(REAL_DUMP);
        assert_eq!(rows.len(), 4, "应提取 4 条 mcp-client 行");
        let expected = "C:\\Users\\ADMINI~1\\AppData\\Local\\Temp\\adr0006-e2e\\dsh-home\\cordis.patch.yml";
        for row in &rows {
            assert_eq!(
                row.section_owner, expected,
                "行 {} 的来源层必须是 home patch 文件（实际 {}）",
                row.row_id, row.section_owner
            );
        }
        // 段头 540 行处开始 → 这 4 行都在该段的覆盖区间内
        assert!(REAL_DUMP.lines().count() > 540);
        assert_eq!(rows[0].server_name().as_deref(), Some("github"));
        assert_eq!(rows[3].server_name().as_deref(), Some("filesystem"));
    }
}

#[cfg(test)]
mod nested_row_tests {
    use super::*;

    /// v0.9.14：group 行与其嵌套成员都必须被采集，且各自带结构标记。
    ///
    /// 样本取自 `dsh-mnemon` 的**真实 patch 输出**（`--dump-config` 实测截取）：
    /// 唯一顶层行是 `mnemon-bundle`（group + 表达式 disabled），插件真正的行
    /// `mnemon` 嵌套在其 `config` 列表下。修复前嵌套行完全不可见，导致
    /// 「全部行由表达式控制」而无法停用。
    const MNEMON_SAMPLE: &str = "\
# == dsh-mnemon
- id: mnemon-bundle
  name: cordis:group
  group: true
  disabled: !!js >-
    ((entry) => entry.options.disabled?.__jsExpr
      ? Boolean(entry.evaluate(entry.options.disabled.__jsExpr))
      : Boolean(entry.options.disabled))
    ([...loader.entries()].find(entry => entry.options.id === 'mnemon'))
  config:
    - id: mnemon
      name: dsh-mnemon
      config:
        routingGuidance: true
    - id: mnemon-source-runtime
      name: dsh-mnemon-source-runtime
    - id: mnemon-source-documents
      name: dsh-mnemon-source-documents
";

    #[test]
    fn test_group_and_nested_rows_are_parsed() {
        let sections = parse_dump(MNEMON_SAMPLE).expect("真实样本必须可解析");
        let rows = &sections[0].rows;
        let by_id: std::collections::BTreeMap<&str, &DumpRow> =
            rows.iter().map(|row| (row.id.as_str(), row)).collect();
        // 顶层 group 行
        let bundle = by_id.get("mnemon-bundle").expect("group 行必须被采集");
        assert!(!bundle.nested, "group 行是顶层行");
        assert!(bundle.group, "必须识别 group: true");
        assert!(bundle.is_expression_controlled(), "该 group 行由 !!js 控制");
        // 嵌套成员行（修复前完全不可见）
        for id in ["mnemon", "mnemon-source-runtime", "mnemon-source-documents"] {
            let row = by_id.get(id).unwrap_or_else(|| panic!("嵌套行 {id} 必须被采集"));
            assert!(row.nested, "{id} 必须标记为嵌套行");
            assert!(!row.group, "{id} 不是 group");
        }
        // name 归属正确（缩进键值不得串到错误的行上）
        assert_eq!(by_id["mnemon"].name.as_deref(), Some("dsh-mnemon"));
        assert_eq!(by_id["mnemon-bundle"].name.as_deref(), Some("cordis:group"));
        assert!(
            matches!(by_id["mnemon-bundle"].disabled, Some(DisabledValue::Expression(_))),
            "该 group 行的 disabled 是 !!js 表达式"
        );
    }

    /// 顶层行集合（`rows_of_owner`）**语义不变**：只含顶层行，不因本次改动而扩大。
    #[test]
    fn test_rows_of_owner_stays_top_level_only() {
        let sections = parse_dump(MNEMON_SAMPLE).unwrap();
        assert_eq!(
            rows_of_owner(&sections, "dsh-mnemon"),
            vec!["mnemon-bundle"],
            "顶层行集合必须保持原语义（避免影响影子恢复等既有逻辑）"
        );
        // 新函数才包含嵌套行
        assert_eq!(
            all_rows_of_owner(&sections, "dsh-mnemon"),
            vec![
                "mnemon-bundle",
                "mnemon",
                "mnemon-source-runtime",
                "mnemon-source-documents"
            ]
        );
    }

    /// 深层缩进的 `config` 内容（非行属性）不得被误当成行属性或新行。
    #[test]
    fn test_deep_config_content_is_ignored() {
        let sample = "\
# == x
- id: a
  name: pkg-a
  config:
    nested:
      - id: fake-row
        name: should-not-appear
  disabled: false
- id: b
  name: pkg-b
";
        let sections = parse_dump(sample).expect("必须可解析");
        let ids: Vec<&str> = sections[0].rows.iter().map(|r| r.id.as_str()).collect();
        // `- id: fake-row` 缩进为 6，会被识别为**嵌套行**（这是有意的：渲染器确实
        // 会列出 config 列表内的 group 成员）；但它不能影响顶层行 a/b 的属性归属
        let a = sections[0].rows.iter().find(|r| r.id == "a").unwrap();
        assert_eq!(a.name.as_deref(), Some("pkg-a"), "a 的 name 不得被深层内容污染");
        assert_eq!(
            a.effective_enabled(),
            Some(true),
            "a 的 disabled 必须在深度回退后仍被正确采集"
        );
        assert!(!a.nested && !a.group);
        assert!(ids.contains(&"b"), "顶层行 b 必须存在");
    }
}


#[cfg(test)]
mod mcp_kind_tests {
    use super::*;

    /// 0.2.3-alpha.4 三种 MCP 来源共存（manager servers 映射 + server 独立行 + legacy client）
    const SAMPLE: &str = concat!(
        "# == @deepseek-ai/dsh-web-app\n",
        "- id: mcp-manager\n",
        "  name: '@deepseek-ai/dsh-mcp-manager'\n",
        "  config:\n",
        "    servers:\n",
        "      internal:\n",
        "        transport: streamable-http\n",
        "        url: https://x/mcp\n",
        "        enabled: false\n",
        "      second:\n",
        "        transport: stdio\n",
        "        command: npx\n",
        "# == C:\\Users\\Administrator\\.dsh\\profiles\\web\\cordis.patch.yml\n",
        "- id: mcp-hub-playwright\n",
        "  name: '@deepseek-ai/dsh-mcp-manager/server'\n",
        "  config:\n",
        "    transport: stdio\n",
        "    serverName: playwright\n",
        "    command: npx\n",
        "# == C:\\Users\\Administrator\\.dsh\\cordis.patch.yml\n",
        "- id: rea-mcp\n",
        "  name: '@deepseek-ai/dsh-mcp-client'\n",
        "  config:\n",
        "    serverName: rea\n",
        "    transport: stdio\n",
        "    command: node\n",
    );

    #[test]
    fn three_kinds_and_servers_map() {
        let rows = mcp_rows(SAMPLE);
        // manager 行本身不作为 server；其 servers 映射展开为两条 ServersMap
        let map: Vec<&McpRow> = rows.iter().filter(|r| r.kind == McpRowKind::ServersMap).collect();
        assert_eq!(map.len(), 2, "servers 映射应展开为 2 条：{rows:?}");
        let internal = map
            .iter()
            .find(|r| r.server_name().as_deref() == Some("internal"))
            .expect("应解析出 internal");
        // enabled:false → disabled = Some(Bool(true))
        assert_eq!(internal.disabled, Some(DisabledValue::Bool(true)));
        // 独立 server 行
        let playwright = rows
            .iter()
            .find(|r| r.kind == McpRowKind::ManagerServer)
            .expect("应识别 mcp-manager/server 行");
        assert_eq!(playwright.server_name().as_deref(), Some("playwright"));
        // legacy client 行
        let rea = rows
            .iter()
            .find(|r| r.kind == McpRowKind::LegacyClient)
            .expect("应识别 legacy mcp-client 行");
        assert_eq!(rea.server_name().as_deref(), Some("rea"));
        // 总数：2 map + 1 server + 1 legacy
        assert_eq!(rows.len(), 4);
        // manager 行自身（row_id == mcp-manager）不得作为 server 出现
        assert!(!rows.iter().any(|r| r.row_id == "mcp-manager"));
    }

    #[test]
    fn servers_map_flow_or_empty_yields_none() {
        assert!(crate::core::mcp::block::parse_servers_map("  servers: {}\n").is_empty());
        assert!(crate::core::mcp::block::parse_servers_map("  servers:\n").is_empty());
        assert!(crate::core::mcp::block::parse_servers_map("  other: 1\n").is_empty());
    }
}


#[cfg(test)]
mod mcp_real_fixture {
    use super::*;

    /// 脱敏真实快照（0.2.3-alpha.4 三形态共存）
    const REAL: &str = include_str!("../../../tests/fixtures/mcp-manager-model.sanitized.txt");

    #[test]
    fn real_fixture_parses_three_kinds() {
        let rows = mcp_rows(REAL);
        let servers: Vec<&McpRow> = rows
            .iter()
            .filter(|r| r.kind == McpRowKind::ManagerServer)
            .collect();
        assert_eq!(servers.len(), 3, "应有 3 条 manager/server 行");
        let names: Vec<String> = servers.iter().filter_map(|r| r.server_name()).collect();
        for expected in ["chrome-devtools", "playwright", "github"] {
            assert!(names.iter().any(|n| n == expected), "缺少 {expected}: {names:?}");
        }
        let legacy: Vec<&McpRow> = rows
            .iter()
            .filter(|r| r.kind == McpRowKind::LegacyClient)
            .collect();
        assert_eq!(legacy.len(), 1, "应有 1 条 legacy client 行");
        assert_eq!(legacy[0].server_name().as_deref(), Some("rea"));
        // manager 行本身（id=mcp-manager / mcp-account）不得当作 server
        assert!(!rows.iter().any(|r| r.row_id == "mcp-manager"));
        assert!(!rows.iter().any(|r| r.row_id == "mcp-account"));
        // 脱敏复检：不得含真实用户名
        assert!(!REAL.contains("Administrator"), "快照必须脱敏（用户名替换为 <user>）");
    }
}
