use std::{fmt, sync::Arc};

use anyhow::{Context as _, Result};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use futures::AsyncReadExt as _;
use http_client::{AsyncBody, HttpClient, Method, Request};
use serde::Deserialize;
use serde_json::json;

/// Jira Cloud's search endpoint pages at most 100 issues; stop after a few pages
/// so a too-broad configuration can't flood the panel.
const PAGE_SIZE: usize = 100;
const MAX_ISSUES: usize = 500;

#[derive(Clone, Debug, PartialEq)]
pub struct JiraSettings {
    pub site: String,
    pub email: String,
    pub statuses: Vec<String>,
    pub projects: Vec<String>,
}

impl JiraSettings {
    /// `https://<site>`, accepting a site configured with or without a scheme or trailing slash.
    pub fn base_url(&self) -> String {
        let site = self.site.trim();
        let host = site
            .strip_prefix("https://")
            .or_else(|| site.strip_prefix("http://"))
            .unwrap_or(site)
            .trim_end_matches('/');
        format!("https://{host}")
    }

    pub fn issue_url(&self, key: &str) -> String {
        format!("{}/browse/{key}", self.base_url())
    }

    pub fn jql(&self) -> String {
        let mut clauses = vec!["assignee = currentUser()".to_string()];
        if self.statuses.is_empty() {
            clauses.push("statusCategory != Done".to_string());
        } else {
            clauses.push(format!("status IN ({})", quoted_list(&self.statuses)));
        }
        if !self.projects.is_empty() {
            clauses.push(format!("project IN ({})", quoted_list(&self.projects)));
        }
        format!("{} ORDER BY updated DESC", clauses.join(" AND "))
    }
}

fn quoted_list(values: &[String]) -> String {
    values
        .iter()
        .map(|value| format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\"")))
        .collect::<Vec<_>>()
        .join(", ")
}

#[derive(Clone, Debug, PartialEq)]
pub struct JiraIssue {
    pub key: String,
    pub summary: String,
    pub status: String,
}

/// Jira rejected the credentials, so the user needs to enter a new API token.
#[derive(Debug)]
pub struct JiraUnauthorized;

impl fmt::Display for JiraUnauthorized {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "Jira rejected the email and API token")
    }
}

impl std::error::Error for JiraUnauthorized {}

#[derive(Deserialize)]
struct SearchResponse {
    #[serde(default)]
    issues: Vec<IssueResponse>,
    #[serde(rename = "nextPageToken")]
    next_page_token: Option<String>,
    #[serde(rename = "isLast", default)]
    is_last: bool,
}

#[derive(Deserialize)]
struct IssueResponse {
    key: String,
    fields: IssueFields,
}

#[derive(Deserialize)]
struct IssueFields {
    #[serde(default)]
    summary: String,
    status: Option<StatusField>,
}

#[derive(Deserialize)]
struct StatusField {
    name: String,
}

pub async fn fetch_assigned_issues(
    http_client: Arc<dyn HttpClient>,
    settings: JiraSettings,
    api_token: String,
) -> Result<Vec<JiraIssue>> {
    let url = format!("{}/rest/api/3/search/jql", settings.base_url());
    let authorization = format!(
        "Basic {}",
        STANDARD.encode(format!("{}:{api_token}", settings.email))
    );
    let jql = settings.jql();
    let mut issues = Vec::new();
    let mut next_page_token: Option<String> = None;

    loop {
        let mut body = json!({
            "jql": jql,
            "fields": ["summary", "status"],
            "maxResults": PAGE_SIZE,
        });
        if let Some(token) = &next_page_token {
            body["nextPageToken"] = json!(token);
        }
        let request = Request::builder()
            .method(Method::POST)
            .uri(&url)
            .header("Authorization", &authorization)
            .header("Accept", "application/json")
            .header("Content-Type", "application/json")
            .body(AsyncBody::from(serde_json::to_string(&body)?))?;

        let mut response = http_client
            .send(request)
            .await
            .with_context(|| format!("couldn't reach {}", settings.base_url()))?;
        let mut response_body = String::new();
        response
            .body_mut()
            .read_to_string(&mut response_body)
            .await?;

        let status = response.status();
        if status.as_u16() == 401 || status.as_u16() == 403 {
            return Err(JiraUnauthorized.into());
        }
        if !status.is_success() {
            anyhow::bail!(
                "Jira returned {status}: {}",
                response_body.chars().take(300).collect::<String>()
            );
        }

        let page = parse_search_response(&response_body)?;
        issues.extend(page.issues);
        next_page_token = page.next_page_token;
        if page.is_last || next_page_token.is_none() || issues.len() >= MAX_ISSUES {
            break;
        }
    }

    issues.truncate(MAX_ISSUES);
    Ok(issues)
}

struct SearchPage {
    issues: Vec<JiraIssue>,
    next_page_token: Option<String>,
    is_last: bool,
}

fn parse_search_response(body: &str) -> Result<SearchPage> {
    let response: SearchResponse =
        serde_json::from_str(body).context("unexpected response from Jira search")?;
    Ok(SearchPage {
        issues: response
            .issues
            .into_iter()
            .map(|issue| JiraIssue {
                key: issue.key,
                summary: issue.fields.summary,
                status: issue
                    .fields
                    .status
                    .map(|status| status.name)
                    .unwrap_or_default(),
            })
            .collect(),
        next_page_token: response.next_page_token,
        is_last: response.is_last,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(statuses: &[&str], projects: &[&str]) -> JiraSettings {
        JiraSettings {
            site: "example.atlassian.net".into(),
            email: "me@example.com".into(),
            statuses: statuses.iter().map(|status| status.to_string()).collect(),
            projects: projects.iter().map(|project| project.to_string()).collect(),
        }
    }

    #[test]
    fn test_jql_with_statuses_and_projects() {
        assert_eq!(
            settings(&["In Progress", "Ready for dev"], &["PRD"]).jql(),
            "assignee = currentUser() AND status IN (\"In Progress\", \"Ready for dev\") \
             AND project IN (\"PRD\") ORDER BY updated DESC"
        );
    }

    #[test]
    fn test_jql_defaults_to_not_done() {
        assert_eq!(
            settings(&[], &[]).jql(),
            "assignee = currentUser() AND statusCategory != Done ORDER BY updated DESC"
        );
    }

    #[test]
    fn test_jql_escapes_quotes() {
        assert_eq!(
            settings(&["Say \"hi\""], &[]).jql(),
            "assignee = currentUser() AND status IN (\"Say \\\"hi\\\"\") ORDER BY updated DESC"
        );
    }

    #[test]
    fn test_base_url_normalization() {
        for site in [
            "example.atlassian.net",
            "https://example.atlassian.net",
            "https://example.atlassian.net/",
            " example.atlassian.net ",
        ] {
            let mut jira = settings(&[], &[]);
            jira.site = site.into();
            assert_eq!(jira.base_url(), "https://example.atlassian.net");
        }
        assert_eq!(
            settings(&[], &[]).issue_url("PRD-1"),
            "https://example.atlassian.net/browse/PRD-1"
        );
    }

    #[test]
    fn test_parse_search_response() {
        let page = parse_search_response(
            r#"{
                "issues": [
                    {"key": "PRD-1", "fields": {"summary": "First", "status": {"name": "In Progress"}}},
                    {"key": "PRD-2", "fields": {"summary": "Second"}}
                ],
                "nextPageToken": "abc",
                "isLast": false
            }"#,
        )
        .unwrap();
        assert_eq!(
            page.issues,
            vec![
                JiraIssue {
                    key: "PRD-1".into(),
                    summary: "First".into(),
                    status: "In Progress".into(),
                },
                JiraIssue {
                    key: "PRD-2".into(),
                    summary: "Second".into(),
                    status: String::new(),
                },
            ]
        );
        assert_eq!(page.next_page_token.as_deref(), Some("abc"));
        assert!(!page.is_last);
    }
}
