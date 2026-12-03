//! Converts Atlassian Document Format (the JSON Jira Cloud uses for rich text)
//! into Markdown that Zed's markdown renderer can display.

use serde_json::Value;

pub fn adf_to_markdown(document: &Value) -> String {
    blocks_to_markdown(children(document))
        .trim_end()
        .to_string()
}

fn node_type(node: &Value) -> &str {
    node.get("type").and_then(Value::as_str).unwrap_or_default()
}

fn children(node: &Value) -> &[Value] {
    node.get("content")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

fn attribute<'a>(node: &'a Value, name: &str) -> Option<&'a Value> {
    node.get("attrs")?.get(name)
}

fn string_attribute<'a>(node: &'a Value, name: &str) -> Option<&'a str> {
    attribute(node, name)?.as_str()
}

fn blocks_to_markdown(nodes: &[Value]) -> String {
    nodes
        .iter()
        .map(block_to_markdown)
        .filter(|block| !block.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn block_to_markdown(node: &Value) -> String {
    match node_type(node) {
        "paragraph" => inline_to_markdown(children(node)),
        "heading" => {
            let level = attribute(node, "level")
                .and_then(Value::as_u64)
                .unwrap_or(1)
                .clamp(1, 6) as usize;
            format!(
                "{} {}",
                "#".repeat(level),
                inline_to_markdown(children(node))
            )
        }
        "bulletList" => list_to_markdown(node, None),
        "orderedList" => {
            let start = attribute(node, "order")
                .and_then(Value::as_u64)
                .unwrap_or(1);
            list_to_markdown(node, Some(start))
        }
        "taskList" => children(node)
            .iter()
            .map(|item| {
                let checked = string_attribute(item, "state") == Some("DONE");
                let marker = if checked { "- [x] " } else { "- [ ] " };
                indent_after_marker(marker, &inline_to_markdown(children(item)))
            })
            .collect::<Vec<_>>()
            .join("\n"),
        "codeBlock" => {
            let language = string_attribute(node, "language").unwrap_or_default();
            let code: String = children(node)
                .iter()
                .filter_map(|text| text.get("text").and_then(Value::as_str))
                .collect();
            format!("```{language}\n{code}\n```")
        }
        "blockquote" | "panel" => prefix_lines(&blocks_to_markdown(children(node)), "> "),
        "rule" => "---".to_string(),
        "table" => table_to_markdown(node),
        "mediaSingle" | "mediaGroup" | "media" => {
            "*📎 Attachment (open in Jira to view)*".to_string()
        }
        "expand" | "nestedExpand" => {
            let body = blocks_to_markdown(children(node));
            match string_attribute(node, "title").filter(|title| !title.is_empty()) {
                Some(title) => format!("**{}**\n\n{body}", escape_markdown(title)),
                None => body,
            }
        }
        "blockCard" | "embedCard" => string_attribute(node, "url")
            .map(|url| format!("<{url}>"))
            .unwrap_or_default(),
        _ if children(node)
            .iter()
            .any(|child| is_inline(node_type(child))) =>
        {
            inline_to_markdown(children(node))
        }
        _ => blocks_to_markdown(children(node)),
    }
}

fn is_inline(node_type: &str) -> bool {
    matches!(
        node_type,
        "text" | "hardBreak" | "mention" | "emoji" | "inlineCard" | "status" | "date"
    )
}

fn list_to_markdown(node: &Value, start: Option<u64>) -> String {
    children(node)
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let marker = match start {
                Some(start) => format!("{}. ", start + index as u64),
                None => "- ".to_string(),
            };
            let body = children(item)
                .iter()
                .map(block_to_markdown)
                .filter(|block| !block.trim().is_empty())
                .collect::<Vec<_>>()
                .join("\n");
            indent_after_marker(&marker, &body)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Puts `marker` before the first line and indents the rest to line up with it,
/// so nested lists and multi-line items stay inside their list item.
fn indent_after_marker(marker: &str, body: &str) -> String {
    let indent = " ".repeat(marker.chars().count());
    body.lines()
        .enumerate()
        .map(|(index, line)| {
            if index == 0 {
                format!("{marker}{line}")
            } else if line.is_empty() {
                String::new()
            } else {
                format!("{indent}{line}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn prefix_lines(text: &str, prefix: &str) -> String {
    text.lines()
        .map(|line| format!("{prefix}{line}").trim_end().to_string())
        .collect::<Vec<_>>()
        .join("\n")
}

fn table_to_markdown(node: &Value) -> String {
    let rows: Vec<Vec<String>> = children(node)
        .iter()
        .map(|row| {
            children(row)
                .iter()
                .map(|cell| {
                    blocks_to_markdown(children(cell))
                        .replace('\n', " ")
                        .replace('|', "\\|")
                })
                .collect()
        })
        .collect();
    let column_count = rows.iter().map(Vec::len).max().unwrap_or(0);
    if column_count == 0 {
        return String::new();
    }

    let format_row = |row: &[String]| {
        let cells: Vec<&str> = (0..column_count)
            .map(|column| row.get(column).map(String::as_str).unwrap_or_default())
            .collect();
        format!("| {} |", cells.join(" | "))
    };
    let mut lines = Vec::with_capacity(rows.len() + 1);
    let mut rows = rows.iter();
    if let Some(header) = rows.next() {
        lines.push(format_row(header));
        lines.push(format!("|{}", " --- |".repeat(column_count)));
    }
    lines.extend(rows.map(|row| format_row(row)));
    lines.join("\n")
}

fn inline_to_markdown(nodes: &[Value]) -> String {
    nodes.iter().map(inline_node_to_markdown).collect()
}

fn inline_node_to_markdown(node: &Value) -> String {
    match node_type(node) {
        "text" => {
            let text = node.get("text").and_then(Value::as_str).unwrap_or_default();
            apply_marks(text, node.get("marks").and_then(Value::as_array))
        }
        "hardBreak" => "  \n".to_string(),
        "mention" => string_attribute(node, "text")
            .map(|text| format!("**{}**", escape_markdown(text)))
            .unwrap_or_default(),
        "emoji" => string_attribute(node, "text")
            .or_else(|| string_attribute(node, "shortName"))
            .unwrap_or_default()
            .to_string(),
        "inlineCard" => string_attribute(node, "url")
            .map(|url| format!("<{url}>"))
            .unwrap_or_default(),
        "status" => string_attribute(node, "text")
            .map(|text| format!("`{text}`"))
            .unwrap_or_default(),
        "date" => string_attribute(node, "timestamp")
            .and_then(|timestamp| timestamp.parse::<i64>().ok())
            .and_then(chrono::DateTime::from_timestamp_millis)
            .map(|date| date.format("%-d %b %Y").to_string())
            .unwrap_or_default(),
        _ => inline_to_markdown(children(node)),
    }
}

fn apply_marks(text: &str, marks: Option<&Vec<Value>>) -> String {
    let marks = marks.map(Vec::as_slice).unwrap_or_default();
    let has_mark = |name: &str| marks.iter().any(|mark| node_type(mark) == name);

    let mut result = if has_mark("code") {
        format!("`{text}`")
    } else {
        escape_markdown(text)
    };
    if has_mark("strike") {
        result = format!("~~{result}~~");
    }
    if has_mark("em") {
        result = format!("*{result}*");
    }
    if has_mark("strong") {
        result = format!("**{result}**");
    }
    if let Some(href) = marks
        .iter()
        .find(|mark| node_type(mark) == "link")
        .and_then(|mark| string_attribute(mark, "href"))
    {
        result = format!("[{result}]({href})");
    }
    result
}

fn escape_markdown(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        if matches!(character, '\\' | '*' | '_' | '`' | '[' | ']' | '<' | '>') {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn text(value: &str) -> Value {
        json!({"type": "text", "text": value})
    }

    fn paragraph(content: Vec<Value>) -> Value {
        json!({"type": "paragraph", "content": content})
    }

    fn document(content: Vec<Value>) -> Value {
        json!({"type": "doc", "version": 1, "content": content})
    }

    #[test]
    fn test_paragraphs_headings_and_marks() {
        let doc = document(vec![
            json!({"type": "heading", "attrs": {"level": 2}, "content": [text("Goal")]}),
            paragraph(vec![
                text("Use "),
                json!({"type": "text", "text": "bold", "marks": [{"type": "strong"}]}),
                text(", "),
                json!({"type": "text", "text": "code_name", "marks": [{"type": "code"}]}),
                text(" and "),
                json!({"type": "text", "text": "a link", "marks": [{"type": "link", "attrs": {"href": "https://example.com"}}]}),
                text(" for snake_case."),
            ]),
        ]);
        assert_eq!(
            adf_to_markdown(&doc),
            "## Goal\n\nUse **bold**, `code_name` and [a link](https://example.com) for snake\\_case."
        );
    }

    #[test]
    fn test_nested_lists() {
        let doc = document(vec![json!({
            "type": "bulletList",
            "content": [
                {"type": "listItem", "content": [
                    paragraph(vec![text("First")]),
                    {"type": "orderedList", "content": [
                        {"type": "listItem", "content": [paragraph(vec![text("Step one")])]},
                        {"type": "listItem", "content": [paragraph(vec![text("Step two")])]}
                    ]}
                ]},
                {"type": "listItem", "content": [paragraph(vec![text("Second")])]}
            ]
        })]);
        assert_eq!(
            adf_to_markdown(&doc),
            "- First\n  1. Step one\n  2. Step two\n- Second"
        );
    }

    #[test]
    fn test_code_block_quote_and_rule() {
        let doc = document(vec![
            json!({"type": "codeBlock", "attrs": {"language": "rust"}, "content": [text("fn main() {}")]}),
            json!({"type": "blockquote", "content": [paragraph(vec![text("Quoted")])]}),
            json!({"type": "rule"}),
        ]);
        assert_eq!(
            adf_to_markdown(&doc),
            "```rust\nfn main() {}\n```\n\n> Quoted\n\n---"
        );
    }

    #[test]
    fn test_table() {
        let cell =
            |value: &str| json!({"type": "tableCell", "content": [paragraph(vec![text(value)])]});
        let doc = document(vec![json!({
            "type": "table",
            "content": [
                {"type": "tableRow", "content": [cell("Store"), cell("Status")]},
                {"type": "tableRow", "content": [cell("Office1"), cell("a | b")]}
            ]
        })]);
        assert_eq!(
            adf_to_markdown(&doc),
            "| Store | Status |\n| --- | --- |\n| Office1 | a \\| b |"
        );
    }

    #[test]
    fn test_inline_nodes() {
        let doc = document(vec![paragraph(vec![
            json!({"type": "mention", "attrs": {"text": "@Kris"}}),
            text(" see "),
            json!({"type": "inlineCard", "attrs": {"url": "https://example.com/x"}}),
            json!({"type": "hardBreak"}),
            json!({"type": "status", "attrs": {"text": "DONE"}}),
            text(" "),
            json!({"type": "emoji", "attrs": {"shortName": ":tada:", "text": "🎉"}}),
        ])]);
        assert_eq!(
            adf_to_markdown(&doc),
            "**@Kris** see <https://example.com/x>  \n`DONE` 🎉"
        );
    }

    #[test]
    fn test_media_and_unknown_nodes() {
        let doc = document(vec![
            json!({"type": "mediaSingle", "content": [{"type": "media", "attrs": {"id": "1"}}]}),
            json!({"type": "someFutureNode", "content": [paragraph(vec![text("Still shown")])]}),
        ]);
        assert_eq!(
            adf_to_markdown(&doc),
            "*📎 Attachment (open in Jira to view)*\n\nStill shown"
        );
    }

    #[test]
    fn test_empty_document() {
        assert_eq!(adf_to_markdown(&json!(null)), "");
        assert_eq!(adf_to_markdown(&document(vec![])), "");
    }
}
