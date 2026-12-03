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

/// Sends an authenticated request to Jira and returns the response body.
async fn send_request(
    http_client: &Arc<dyn HttpClient>,
    settings: &JiraSettings,
    api_token: &str,
    method: Method,
    url: &str,
    body: Option<serde_json::Value>,
) -> Result<String> {
    let authorization = format!(
        "Basic {}",
        STANDARD.encode(format!("{}:{api_token}", settings.email))
    );
    let mut request = Request::builder()
        .method(method)
        .uri(url)
        .header("Authorization", authorization)
        .header("Accept", "application/json");
    let body = match body {
        Some(body) => {
            request = request.header("Content-Type", "application/json");
            AsyncBody::from(serde_json::to_string(&body)?)
        }
        None => AsyncBody::empty(),
    };

    let mut response = http_client
        .send(request.body(body)?)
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
    Ok(response_body)
}

pub async fn fetch_assigned_issues(
    http_client: Arc<dyn HttpClient>,
    settings: JiraSettings,
    api_token: String,
) -> Result<Vec<JiraIssue>> {
    let url = format!("{}/rest/api/3/search/jql", settings.base_url());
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
        let response_body = send_request(
            &http_client,
            &settings,
            &api_token,
            Method::POST,
            &url,
            Some(body),
        )
        .await?;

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

#[derive(Clone, Debug, PartialEq)]
pub struct JiraIssueDetails {
    pub key: String,
    pub summary: String,
    pub status: String,
    pub issue_type: Option<String>,
    pub priority: Option<String>,
    pub assignee: Option<String>,
    pub reporter: Option<String>,
    pub created: Option<String>,
    pub updated: Option<String>,
    pub description_markdown: String,
}

#[derive(Deserialize)]
struct IssueDetailsResponse {
    key: String,
    fields: IssueDetailsFields,
}

#[derive(Deserialize)]
struct IssueDetailsFields {
    #[serde(default)]
    summary: String,
    status: Option<NamedField>,
    #[serde(rename = "issuetype")]
    issue_type: Option<NamedField>,
    priority: Option<NamedField>,
    assignee: Option<UserField>,
    reporter: Option<UserField>,
    created: Option<String>,
    updated: Option<String>,
    description: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct NamedField {
    name: String,
}

#[derive(Deserialize)]
struct UserField {
    #[serde(rename = "displayName")]
    display_name: String,
}

pub async fn fetch_issue_details(
    http_client: Arc<dyn HttpClient>,
    settings: JiraSettings,
    api_token: String,
    key: String,
) -> Result<JiraIssueDetails> {
    let url = format!(
        "{}/rest/api/3/issue/{key}?fields=summary,status,issuetype,priority,assignee,reporter,created,updated,description",
        settings.base_url()
    );
    let body = send_request(&http_client, &settings, &api_token, Method::GET, &url, None).await?;
    parse_issue_details(&body)
}

fn parse_issue_details(body: &str) -> Result<JiraIssueDetails> {
    let response: IssueDetailsResponse =
        serde_json::from_str(body).context("unexpected response from Jira issue")?;
    let fields = response.fields;
    Ok(JiraIssueDetails {
        key: response.key,
        summary: fields.summary,
        status: fields.status.map(|status| status.name).unwrap_or_default(),
        issue_type: fields.issue_type.map(|issue_type| issue_type.name),
        priority: fields.priority.map(|priority| priority.name),
        assignee: fields.assignee.map(|user| user.display_name),
        reporter: fields.reporter.map(|user| user.display_name),
        created: fields.created,
        updated: fields.updated,
        description_markdown: fields
            .description
            .as_ref()
            .map(crate::adf::adf_to_markdown)
            .unwrap_or_default(),
    })
}

/// Formats a Jira timestamp like `2026-11-20T10:15:30.123+0200` as `20 Nov 2026`.
pub fn format_jira_date(timestamp: &str) -> String {
    chrono::DateTime::parse_from_str(timestamp, "%Y-%m-%dT%H:%M:%S%.f%z")
        .map(|date| date.format("%-d %b %Y").to_string())
        .unwrap_or_else(|_| timestamp.to_string())
}

/// A git branch name like `PRD-6864-office1-usg-email-templates`, so Jira links
/// the branch and its pull requests back to the task.
pub fn branch_name(key: &str, summary: &str) -> String {
    const MAX_SLUG_LENGTH: usize = 40;
    let mut slug = String::new();
    for word in summary
        .split(|character: char| !character.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
    {
        let word = word.to_ascii_lowercase();
        let separator_length = usize::from(!slug.is_empty());
        if slug.len() + separator_length + word.len() > MAX_SLUG_LENGTH {
            break;
        }
        if !slug.is_empty() {
            slug.push('-');
        }
        slug.push_str(&word);
    }
    if slug.is_empty() {
        key.to_string()
    } else {
        format!("{key}-{slug}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_branch_name() {
        assert_eq!(
            branch_name(
                "PRD-6864",
                "[Office1][USG] Email templates: show the automatically added extra services"
            ),
            "PRD-6864-office1-usg-email-templates-show-the"
        );
        assert_eq!(
            branch_name("PRD-7040", "Admin - Versus - Скриване на цената"),
            "PRD-7040-admin-versus"
        );
        assert_eq!(branch_name("PRD-1", "Скриване"), "PRD-1");
    }

    #[test]
    fn test_format_jira_date() {
        assert_eq!(
            format_jira_date("2026-11-20T10:15:30.123+0200"),
            "20 Nov 2026"
        );
        assert_eq!(format_jira_date("not a date"), "not a date");
    }

    #[test]
    fn test_parse_issue_details() {
        let details = parse_issue_details(
            r#"{
                "key": "PRD-1",
                "fields": {
                    "summary": "Title",
                    "status": {"name": "In Progress"},
                    "issuetype": {"name": "Task"},
                    "priority": null,
                    "assignee": {"displayName": "Kris"},
                    "reporter": null,
                    "created": "2026-11-20T10:15:30.123+0200",
                    "description": {"type": "doc", "version": 1, "content": [
                        {"type": "paragraph", "content": [{"type": "text", "text": "Body"}]}
                    ]}
                }
            }"#,
        )
        .unwrap();
        assert_eq!(details.key, "PRD-1");
        assert_eq!(details.status, "In Progress");
        assert_eq!(details.issue_type.as_deref(), Some("Task"));
        assert_eq!(details.priority, None);
        assert_eq!(details.assignee.as_deref(), Some("Kris"));
        assert_eq!(details.updated, None);
        assert_eq!(details.description_markdown, "Body");
    }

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
