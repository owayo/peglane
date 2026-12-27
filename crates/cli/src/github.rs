//! Read-only snapshots. The query and the projection deliberately omit bodies and comments.
mod account;
pub use account::Account;
use chrono::{DateTime, Utc};
use std::{collections::HashSet, process::Command, sync::LazyLock, time::Duration};
use ureq::{
    Agent,
    tls::{RootCerts, TlsConfig, TlsProvider},
};
use zeroize::Zeroizing;

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};

const ISSUE: &str = r#"
fragment IssueFields on Issue {
  __typename number title url state closedAt
  assignees(first: 100) { nodes { login } }
  labels(first: 100) { nodes { name } }
  linkedBranches(first: 1) { totalCount }
  closedByPullRequestsReferences(first: 100, includeClosedPrs: false) {
    nodes { number state repository { nameWithOwner } }
  }
}"#;

const PULL_REQUEST: &str = r#"
fragment PullFields on PullRequest {
  __typename number title url prState: state
  assignees(first: 100) { nodes { login } }
  labels(first: 100) { nodes { name } }
  closingIssuesReferences(first: 100) {
    nodes { number state repository { nameWithOwner } }
  }
}"#;

const OPEN: &str = r#"
query Open($owner: String!, $name: String!, $endCursor: String) {
  viewer { login }
  repository(owner: $owner, name: $name) {
    issues(states: OPEN, first: 50, after: $endCursor) {
      totalCount
      nodes { ...IssueFields }
      pageInfo { hasNextPage endCursor }
    }
  }
}"#;

// Paginate the viewer connection itself. An issue search stops at 1,000 hits.
const CREATED: &str = r#"
query Created($endCursor: String) {
  viewer {
    login
    issues(states: OPEN, first: 50, after: $endCursor) {
      totalCount
      nodes { ...IssueFields repository { nameWithOwner } author { login } }
      pageInfo { hasNextPage endCursor }
    }
  }
}"#;

#[derive(Deserialize)]
struct Nodes<T> {
    nodes: Vec<T>,
}

#[derive(Deserialize)]
struct User {
    login: String,
}

#[derive(Deserialize)]
struct Label {
    name: String,
}

#[derive(Deserialize)]
struct Branches {
    #[serde(rename = "totalCount")]
    count: u64,
}

#[derive(Deserialize)]
struct Repository {
    #[serde(rename = "nameWithOwner")]
    name: String,
}

#[derive(Deserialize)]
struct Link {
    number: u64,
    state: String,
    repository: Repository,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Node {
    #[serde(rename = "__typename")]
    kind: String,
    number: u64,
    title: String,
    url: String,
    #[serde(alias = "prState")]
    state: String,
    closed_at: Option<String>,
    assignees: Nodes<User>,
    labels: Nodes<Label>,
    linked_branches: Option<Branches>,
    closed_by_pull_requests_references: Option<Nodes<Link>>,
    closing_issues_references: Option<Nodes<Link>>,
}

fn project(repo: &str, viewer: &str, input: Value) -> Result<Value> {
    let node: Node = serde_json::from_value(input).context("incomplete GitHub response")?;
    let is_issue = node.kind == "Issue";
    ensure!(
        is_issue || node.kind == "PullRequest",
        "unknown GitHub object"
    );
    let page = if is_issue { "issues" } else { "pull" };
    ensure!(
        node.number > 0
            && node
                .url
                .eq_ignore_ascii_case(&format!("https://github.com/{repo}/{page}/{}", node.number)),
        "GitHub returned an unexpected repository or number"
    );
    ensure!(
        matches!(node.state.as_str(), "OPEN" | "CLOSED" | "MERGED"),
        "unknown GitHub state"
    );
    let assignees: Vec<_> = node.assignees.nodes.into_iter().map(|u| u.login).collect();
    let assignee = if assignees.is_empty() {
        "none"
    } else if assignees.iter().all(|a| a.eq_ignore_ascii_case(viewer)) {
        "self"
    } else {
        "other"
    };
    let links = if is_issue {
        node.closed_by_pull_requests_references
    } else {
        node.closing_issues_references
    }
    .context("missing GitHub Issue/PR links")?;
    // GitHub sometimes includes merged PRs even when includeClosedPrs is false.
    let link = links
        .nodes
        .iter()
        .filter(|l| !is_issue || l.state == "OPEN")
        .min_by_key(|l| {
            (
                !l.repository.name.eq_ignore_ascii_case(repo),
                l.state != "OPEN",
                l.number,
            )
        });
    let branch = is_issue && node.linked_branches.context("missing branch status")?.count > 0;
    let mut output = json!({
        "repo": repo.to_ascii_lowercase(), "number": node.number, "title": node.title,
        "kind": if is_issue { "issue" } else { "pr" }, "url": node.url,
        "state": node.state.to_ascii_lowercase(), "assignee": assignee, "assignees": assignees,
        "labels": node.labels.nodes.into_iter().map(|l| l.name).collect::<Vec<_>>(),
        "branch": branch, "issue": null, "pr": null,
    });
    if is_issue && node.state == "CLOSED" {
        output["closed_at"] = json!(node.closed_at);
    }
    if let Some(link) = link {
        let field = if is_issue { "pr" } else { "issue" };
        output[field] = json!(link.number);
        output[format!("{field}_repo")] = json!(link.repository.name.to_ascii_lowercase());
    }
    Ok(output)
}

enum Auth {
    Gh,
    Pat(Zeroizing<String>),
}

impl Auth {
    fn method(&self) -> &'static str {
        match self {
            Self::Gh => "gh",
            Self::Pat(_) => "pat",
        }
    }
}

pub struct Client {
    login: String,
    auth: Auth,
}

fn gh_command(document: &str, variables: &Value) -> Result<Command> {
    let mut cmd = Command::new("gh");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    cmd.env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .args(["api", "graphql", "--hostname", "github.com"])
        .args(["-f", &format!("query={document}")]);
    for (key, value) in variables
        .as_object()
        .context("Expected GraphQL variables")?
    {
        let text = value.as_str().context("Expected a string variable")?;
        cmd.args(["-f", &format!("{key}={text}")]);
    }
    Ok(cmd)
}

fn wait_for_gh(
    child: &mut std::process::Child,
    timeout: Duration,
) -> Result<std::process::ExitStatus> {
    let started = std::time::Instant::now();
    loop {
        let failure = match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) if started.elapsed() < timeout => {
                std::thread::sleep(Duration::from_millis(25));
                continue;
            }
            Ok(None) => anyhow::anyhow!("GitHub CLI timed out."),
            Err(error) => anyhow::Error::new(error).context("Cannot check GitHub CLI status"),
        };
        // The child can exit between try_wait and kill. Reap it in either case.
        let _ = child.kill();
        child.wait().context("Cannot wait for GitHub CLI to exit")?;
        return Err(failure);
    }
}

fn gh_response(mut command: Command) -> Result<Value> {
    use std::{
        io::{BufReader, Seek},
        process::Stdio,
    };
    // Avoid blocking on full pipes or waiting for EOF from inherited handles.
    let mut output = tempfile::tempfile()?;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(output.try_clone()?)
        .stderr(Stdio::null())
        .spawn()
        .context("Cannot run GitHub CLI. Check that gh is on PATH.")?;
    let status = wait_for_gh(&mut child, Duration::from_secs(30))?;
    ensure!(
        status.success(),
        "GitHub CLI failed. Check gh auth status and repository access."
    );
    output.rewind()?;
    serde_json::from_reader(BufReader::new(output)).context("Invalid GitHub CLI response")
}

#[derive(Debug)]
pub(crate) struct HttpFailure {
    pub status: u16,
    pub retry_after: Duration,
}

impl std::fmt::Display for HttpFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.status {
            401 => f.write_str("GitHub rejected the token. Reconnect in Settings."),
            403 | 429 => {
                f.write_str("GitHub denied access. Check token permissions and rate limits.")
            }
            status => write!(f, "GitHub returned HTTP {status}"),
        }
    }
}

impl std::error::Error for HttpFailure {}

fn retry_hint(
    after: Option<&str>,
    left: Option<&str>,
    reset: Option<&str>,
    now: DateTime<Utc>,
) -> Duration {
    let until = |time: i64| time.saturating_sub(now.timestamp()).max(0) as u64;
    let delay = after.and_then(|text| {
        text.parse::<u64>().ok().or_else(|| {
            DateTime::parse_from_rfc2822(text)
                .ok()
                .map(|date| until(date.timestamp()))
        })
    });
    let reset = reset
        .filter(|_| left == Some("0"))
        .and_then(|text| text.parse().ok())
        .map(until);
    Duration::from_secs(delay.max(reset).unwrap_or_default().min(86_400))
}

#[test]
fn github_cli_timeout_reaps_the_child() -> Result<()> {
    const STUB: &str = "PEGLANE_TEST_GH_STALL";
    if std::env::var_os(STUB).is_some() {
        std::thread::sleep(Duration::from_secs(60));
        return Ok(());
    }
    let mut child = Command::new(std::env::current_exe()?)
        .args(["--exact", "github::github_cli_timeout_reaps_the_child"])
        .env(STUB, "1")
        .stdout(std::process::Stdio::null())
        .spawn()?;
    let error = wait_for_gh(&mut child, Duration::from_millis(50)).unwrap_err();
    assert!(error.to_string().contains("timed out"));
    assert!(!child.try_wait()?.unwrap().success());
    Ok(())
}

#[test]
fn github_retry_hints_use_remaining_budget_and_bound_server_delays() {
    let now = chrono::DateTime::from_timestamp(100, 0).unwrap();
    let hint = |after, left, reset| retry_hint(after, left, reset, now).as_secs();
    assert_eq!(hint(Some("70"), None, None), 70);
    assert_eq!(hint(Some("Thu, 01 Jan 1970 00:03:00 GMT"), None, None), 80);
    assert_eq!(hint(None, Some("0"), Some("850")), 750);
    assert_eq!(hint(None, Some("1"), Some("850")), 0);
    assert_eq!(hint(Some("not a date"), Some("0"), Some("50")), 0);
    assert_eq!(hint(Some("999999999"), None, None), 86_400);
}

impl Client {
    // Only static read queries and validated numeric aliases reach this endpoint.
    fn post(&self, document: &str, variables: &Value) -> Result<Value> {
        let Auth::Pat(token) = &self.auth else {
            return gh_response(gh_command(document, variables)?);
        };
        static HTTP: LazyLock<Agent> = LazyLock::new(|| {
            Agent::config_builder()
                .tls_config(
                    TlsConfig::builder()
                        .provider(TlsProvider::NativeTls)
                        .root_certs(RootCerts::PlatformVerifier)
                        .build(),
                )
                .https_only(true)
                .max_redirects(0)
                .http_status_as_error(false)
                .timeout_global(Some(Duration::from_secs(30)))
                .user_agent(concat!("Peglane/", env!("CARGO_PKG_VERSION")))
                .build()
                .new_agent()
        });
        let mut response = HTTP
            .post("https://api.github.com/graphql")
            .header("Authorization", format!("Bearer {}", token.as_str()))
            .send_json(json!({"query":document,"variables":variables}))
            .map_err(|_| anyhow::anyhow!("Cannot reach the GitHub API"))?;
        if !response.status().is_success() {
            let header = |key: &str| response.headers().get(key)?.to_str().ok();
            return Err(HttpFailure {
                status: response.status().as_u16(),
                retry_after: retry_hint(
                    header("retry-after"),
                    header("x-ratelimit-remaining"),
                    header("x-ratelimit-reset"),
                    Utc::now(),
                ),
            }
            .into());
        }
        response
            .body_mut()
            .with_config()
            .limit(16 * 1024 * 1024)
            .read_json()
            .map_err(|_| anyhow::anyhow!("Invalid GitHub API response"))
    }

    fn query(&self, document: &str, variables: &Value) -> Result<Value> {
        let page = self.post(document, variables)?;
        ensure!(
            viewer(&page)?.eq_ignore_ascii_case(&self.login),
            "GitHub account changed. Reconnect in Settings."
        );
        Ok(page)
    }
}

fn repo_variables(repo: &str) -> Result<Value> {
    peglane_core::validate_repo(repo)?;
    let (owner, name) = repo.split_once('/').context("expected owner/repo")?;
    Ok(json!({"owner":owner,"name":name}))
}

// Project each node before requesting the next page. The caller keeps its
// rows private until the unique issue count matches the entire connection.
fn query_pages(
    repo: Option<&str>,
    mut post: impl FnMut(&Value) -> Result<Value>,
    mut visit: impl FnMut(&str, Value) -> Result<()>,
) -> Result<(String, u64)> {
    let (root, mut variables) = match repo {
        Some(repo) => ("repository", repo_variables(repo)?),
        None => ("viewer", json!({})),
    };
    let mut first = None;
    let mut cursors = HashSet::new();
    loop {
        let mut page = post(&variables)?;
        let user = viewer(&page)?;
        let issues = &page["data"][root]["issues"];
        let count = issues["totalCount"]
            .as_u64()
            .context("missing GitHub issue count")?;
        let (login, total) = first.get_or_insert_with(|| (user.to_owned(), count));
        ensure!(
            user.eq_ignore_ascii_case(login),
            "GitHub account changed during refresh"
        );
        ensure!(*total == count, "GitHub issue count changed during refresh");
        let info = &issues["pageInfo"];
        let more = info["hasNextPage"]
            .as_bool()
            .context("missing GitHub pagination")?;
        if more {
            let cursor = info["endCursor"]
                .as_str()
                .filter(|c| !c.is_empty())
                .context("missing GitHub cursor")?;
            ensure!(cursors.insert(cursor.to_owned()), "repeated GitHub cursor");
            variables["endCursor"] = json!(cursor);
        }
        let Value::Array(nodes) = page["data"][root]["issues"]["nodes"].take() else {
            anyhow::bail!("missing GitHub issues");
        };
        for node in nodes {
            visit(login, node)?;
        }
        if !more {
            return Ok((login.clone(), count));
        }
    }
}

fn viewer(page: &Value) -> Result<&str> {
    ensure!(
        page["errors"].is_null(),
        "GitHub could not read the requested data. Check repository access and token permissions."
    );
    page["data"]["viewer"]["login"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .context("missing GitHub viewer")
}

fn read_page(mut page: Value) -> Result<(String, Value)> {
    let viewer = viewer(&page)?.to_owned();
    let repo = page["data"]["repository"].take();
    ensure!(repo.is_object(), "missing GitHub repository");
    Ok((viewer, repo))
}

pub(crate) const LOOKUP_BATCH: usize = 40;

impl Client {
    // Re-check absent numbers directly. Batch independent lookups to avoid a round trip per issue.
    pub(crate) fn by_number(&self, repo: &str, numbers: &[u64]) -> Result<Vec<Value>> {
        let mut doc = String::from(
            "query ByNumber($owner: String!, $name: String!) { viewer { login } repository(owner: $owner, name: $name) {",
        );
        for n in numbers {
            ensure!((1..=i32::MAX as u64).contains(n), "invalid GitHub number");
            doc.push_str(&format!(
                " n{n}: issueOrPullRequest(number: {n}) {{ ...IssueFields ...PullFields }}"
            ));
        }
        doc.push_str(" } }");
        doc.push_str(ISSUE);
        doc.push_str(PULL_REQUEST);
        let (viewer, mut result) = read_page(self.query(&doc, &repo_variables(repo)?)?)?;
        let mut rows = Vec::new();
        for n in numbers {
            let item = result[format!("n{n}")].take();
            if !item.is_null() {
                ensure!(item["number"] == *n, "GitHub returned a different number");
                rows.push(project(repo, &viewer, item)?);
            }
        }
        Ok(rows)
    }

    pub fn state(&self, repo: &str, number: u64) -> Result<Value> {
        self.by_number(repo, &[number])?
            .pop()
            .context("GitHub Issue or PR not found")
    }

    /// Coordination needs the complete closing set and current head in one observation.
    pub fn coordination_target(&self, repo: &str, number: u64) -> Result<(String, Vec<u64>)> {
        ensure!((1..=i32::MAX as u64).contains(&number), "Invalid PR number");
        let doc = format!(
            "query Coordination($owner: String!, $name: String!) {{
            viewer {{ login }} repository(owner: $owner, name: $name) {{
                nameWithOwner pullRequest(number: {number}) {{
                    number state headRefOid closingIssuesReferences(first: 100) {{
                        totalCount nodes {{ number state repository {{ nameWithOwner }} }}
                    }}
                }}
            }}
        }}"
        );
        let (_, data) = read_page(self.query(&doc, &repo_variables(repo)?)?)?;
        coordination_target(repo, number, &data)
    }

    pub fn refresh(&self, repo: &str, tracked: &[u64]) -> Result<Vec<Value>> {
        let document = format!("{OPEN}{ISSUE}");
        collect_repo(
            repo,
            tracked,
            |vars| self.query(&document, vars),
            |repo, numbers| self.by_number(repo, numbers),
        )
    }

    /// Return the active github.com account and its open issues across repositories.
    /// The daemon also checks local claims before showing an issue as unstarted.
    pub fn created(&self) -> Result<(String, Vec<Value>)> {
        let document = format!("{CREATED}{ISSUE}");
        collect_created(|vars| self.query(&document, vars))
    }
}

fn coordination_target(repo: &str, number: u64, data: &Value) -> Result<(String, Vec<u64>)> {
    let pr = &data["pullRequest"];
    let links = &pr["closingIssuesReferences"];
    let head = pr["headRefOid"].as_str().context("Missing PR head")?;
    let nodes = links["nodes"]
        .as_array()
        .context("Missing closing Issues")?;
    ensure!(
        data["nameWithOwner"]
            .as_str()
            .is_some_and(|r| r.eq_ignore_ascii_case(repo))
            && pr["number"] == number
            && pr["state"] == "OPEN"
            && head.len() == 40
            && head.bytes().all(|c| c.is_ascii_hexdigit())
            && links["totalCount"] == nodes.len() as u64
            && !nodes.is_empty(),
        "Expected an open PR with a complete list of closing Issues"
    );
    let mut issues = Vec::new();
    for item in nodes {
        let link: Link = serde_json::from_value(item.clone())?;
        ensure!(
            link.repository.name.eq_ignore_ascii_case(repo)
                && link.state == "OPEN"
                && link.number > 0
                && link.number != number,
            "Coordination requires open Issues in the PR repository"
        );
        issues.push(link.number);
    }
    issues.sort_unstable();
    ensure!(
        issues.windows(2).all(|w| w[0] != w[1]),
        "Duplicate closing Issue"
    );
    Ok((head.to_owned(), issues))
}

pub fn is_complete(kind: &str, state: &str) -> bool {
    match kind {
        "issue" => state.eq_ignore_ascii_case("closed"),
        "pr" => state.eq_ignore_ascii_case("merged"),
        _ => false,
    }
}

// A caller-provided completion snapshot may predate support for closed_at.
// Never substitute the time of the poll or of a later edit.
pub fn closed_at(data: &Value) -> Option<&str> {
    data["closed_at"]
        .as_str()
        .filter(|at| chrono::DateTime::parse_from_rfc3339(at).is_ok())
}

pub fn unstarted(row: &Value) -> bool {
    // Assignment is metadata. The daemon checks the current Peglane claim after the fetch.
    row["kind"] == "issue"
        && row["state"] == "open"
        && row["branch"] == false
        && row.get("pr").is_some_and(Value::is_null)
}

fn collect_created(post: impl FnMut(&Value) -> Result<Value>) -> Result<(String, Vec<Value>)> {
    let mut seen = HashSet::new();
    let mut rows = Vec::new();
    let (login, count) = query_pages(None, post, |login, node| {
        let repo = node["repository"]["nameWithOwner"]
            .as_str()
            .context("missing GitHub repository")?
            .to_ascii_lowercase();
        peglane_core::validate_repo(&repo)?;
        let author = node["author"]["login"]
            .as_str()
            .context("missing GitHub issue author")?;
        let number = node["number"]
            .as_u64()
            .context("missing GitHub issue number")?;
        if seen.insert((repo.clone(), number)) && author.eq_ignore_ascii_case(login) {
            let row = project(&repo, login, node)?;
            if row["kind"] == "issue" && row["state"] == "open" {
                rows.push(row);
            }
        }
        Ok(())
    })?;
    ensure!(seen.len() as u64 == count, "incomplete GitHub issue list");
    Ok((login, rows))
}

fn collect_repo(
    repo: &str,
    tracked: &[u64],
    post: impl FnMut(&Value) -> Result<Value>,
    lookup: impl Fn(&str, &[u64]) -> Result<Vec<Value>>,
) -> Result<Vec<Value>> {
    let mut rows = Vec::new();
    let mut seen = HashSet::new();
    let (_, count) = query_pages(Some(repo), post, |viewer, item| {
        let row = project(repo, viewer, item)?;
        if seen.insert(row["number"].as_u64().context("missing number")?) {
            rows.push(row);
        }
        Ok(())
    })?;
    ensure!(seen.len() as u64 == count, "incomplete GitHub issue list");
    let missing: Vec<_> = tracked
        .iter()
        .copied()
        .filter(|n| seen.insert(*n))
        .collect();
    for batch in missing.chunks(LOOKUP_BATCH) {
        rows.extend(lookup(repo, batch)?);
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coordination_requires_complete_open_links_on_the_same_repository() {
        let head = "0123456789abcdef0123456789abcdef01234567";
        let data = json!({"nameWithOwner":"A/B","pullRequest":{"number":4,"state":"OPEN",
        "headRefOid":head,"closingIssuesReferences":{"totalCount":2,"nodes":[
            {"number":3,"state":"OPEN","repository":{"nameWithOwner":"a/b"}},
            {"number":1,"state":"OPEN","repository":{"nameWithOwner":"A/B"}}
        ]}}});
        assert_eq!(
            coordination_target("a/b", 4, &data).unwrap(),
            (head.into(), vec![1, 3])
        );
        for (path, bad) in [
            ("/state", json!("MERGED")),
            ("/headRefOid", json!("short")),
            ("/closingIssuesReferences/totalCount", json!(3)),
            (
                "/closingIssuesReferences/nodes/1/repository/nameWithOwner",
                json!("other/repo"),
            ),
            ("/closingIssuesReferences/nodes/0/number", json!(1)),
        ] {
            let mut changed = data.clone();
            *changed["pullRequest"].pointer_mut(path).unwrap() = bad;
            assert!(coordination_target("a/b", 4, &changed).is_err());
        }
    }

    #[test]
    fn gh_sends_only_read_query_and_raw_variables_to_github_dot_com() -> Result<()> {
        let cmd = gh_command(
            "query Viewer { viewer { login } }",
            &json!({"endCursor":"a/+=="}),
        )?;
        assert_eq!(cmd.get_program(), "gh");
        assert_eq!(
            cmd.get_args().collect::<Vec<_>>(),
            [
                "api",
                "graphql",
                "--hostname",
                "github.com",
                "-f",
                "query=query Viewer { viewer { login } }",
                "-f",
                "endCursor=a/+=="
            ]
        );
        Ok(())
    }

    #[test]
    fn pagination_sends_opaque_cursors_and_rejects_a_loop() -> Result<()> {
        for repo in [None, Some("org/project")] {
            let key = if repo.is_some() {
                "repository"
            } else {
                "viewer"
            };
            let page = |more| {
                let mut page = json!({"data":{"viewer":{"login":"Me"}}});
                page["data"][key]["issues"] = json!({"totalCount":2, "nodes":[issue(1)],
                    "pageInfo":{"hasNextPage":more, "endCursor":"a/+=="}});
                page
            };
            let projected = std::cell::Cell::new(0);
            query_pages(
                repo,
                |vars| {
                    let first = vars["endCursor"].is_null();
                    if repo.is_some() {
                        assert_eq!(vars["owner"], "org");
                        assert_eq!(vars["name"], "project");
                    }
                    if !first {
                        assert_eq!(vars["endCursor"], "a/+==");
                        assert_eq!(projected.get(), 1);
                    }
                    Ok(page(first))
                },
                |_, _| {
                    projected.set(projected.get() + 1);
                    Ok(())
                },
            )?;
            assert_eq!(projected.get(), 2);
            assert!(query_pages(repo, |_| Ok(page(true)), |_, _| Ok(())).is_err());
        }
        assert!(query_pages(None, |_| Ok(json!({})), |_, _| Ok(())).is_err());
        Ok(())
    }

    fn issue(n: u64) -> Value {
        json!({
            "__typename": "Issue", "number": n, "title": "subject", "state": "OPEN",
            "url": format!("https://github.com/Org/Repo/issues/{n}"),
            "labels": {"nodes": [{"name":"bug"}]}, "assignees": {"nodes": [{"login":"Me"}]},
            "linkedBranches":{"totalCount": 1}, "body":"never", "comments":["never"],
            "closedByPullRequestsReferences":{"nodes":[
                {"number":1,"state":"MERGED","repository":{"nameWithOwner":"org/repo"}},
                {"number":2,"state":"OPEN","repository":{"nameWithOwner":"org/other"}},
                {"number":3,"state":"OPEN","repository":{"nameWithOwner":"Org/Repo"}}
            ]}
        })
    }

    fn authored(repo: &str, n: u64, author: &str) -> Value {
        let mut node = issue(n);
        node["repository"] = json!({"nameWithOwner":repo});
        node["author"] = json!({"login":author});
        node["url"] = json!(format!("https://github.com/{repo}/issues/{n}"));
        node["assignees"]["nodes"] = json!([]);
        node["linkedBranches"]["totalCount"] = json!(0);
        node["closedByPullRequestsReferences"]["nodes"] = json!([]);
        node
    }

    fn created_page(total: u64, more: bool, nodes: Vec<Value>) -> Value {
        json!({"data":{"viewer":{"login":"Me","issues":{
            "totalCount":total,"nodes":nodes,
            "pageInfo":{"hasNextPage":more,"endCursor":"next"}
        }}}})
    }

    fn replies(pages: impl IntoIterator<Item = Value>) -> impl FnMut(&Value) -> Result<Value> {
        let mut pages = pages.into_iter();
        move |_| pages.next().context("unexpected page request")
    }

    #[test]
    fn created_uses_author_and_repository_across_pages() {
        let mine = authored("Org/Repo", 7, "me");
        let other = authored("Org/Repo", 8, "someone-else");
        let external = authored("Another/Project", 7, "ME");
        let (login, rows) = collect_created(replies([
            created_page(3, true, vec![mine, other]),
            created_page(3, false, vec![external]),
        ]))
        .unwrap();
        assert_eq!(login, "Me");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["repo"], "org/repo");
        assert_eq!(rows[1]["repo"], "another/project");
        assert!(rows.iter().all(unstarted));
        assert!(
            rows.iter()
                .all(|r| r.get("body").is_none() && r.get("comments").is_none())
        );
        assert_eq!(
            collect_created(replies([created_page(0, false, vec![])]))
                .unwrap()
                .1,
            Vec::<Value>::new()
        );
    }

    #[test]
    fn created_accepts_assignees_but_skips_linked_branches_and_open_prs() {
        let mut nodes: Vec<_> = (1..=5).map(|n| authored("Org/Repo", n, "Me")).collect();
        nodes[0]["assignees"]["nodes"] = json!([{"login":"Me"}]);
        nodes[1]["assignees"]["nodes"] = json!([{"login":"other"}]);
        nodes[2]["linkedBranches"]["totalCount"] = json!(1);
        let mut link =
            json!({"number":42,"state":"OPEN","repository":{"nameWithOwner":"Org/Fork"}});
        nodes[3]["closedByPullRequestsReferences"]["nodes"] = json!([link]);
        link["state"] = json!("MERGED");
        nodes[4]["closedByPullRequestsReferences"]["nodes"] = json!([link]);
        let (_, rows) = collect_created(replies([created_page(5, false, nodes)])).unwrap();
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[3]["pr_repo"], "org/fork");
        assert_eq!(
            rows.iter().map(unstarted).collect::<Vec<_>>(),
            [true, true, false, false, true]
        );
        let mut closed = rows[4].clone();
        closed["state"] = json!("closed");
        assert!(!unstarted(&closed));
    }

    #[test]
    fn created_rejects_truncation_errors_and_account_changes() {
        let first = created_page(2, true, vec![authored("Org/Repo", 1, "Me")]);
        let mut last = created_page(2, false, vec![authored("Org/Repo", 2, "Me")]);
        assert!(collect_created(replies([])).is_err());
        assert!(collect_created(replies([first.clone()])).is_err());
        assert!(collect_created(replies([last.clone()])).is_err());
        assert!(collect_created(replies([first.clone(), json!({"errors":[{}]})])).is_err());
        last["data"]["viewer"]["login"] = json!("another");
        assert!(collect_created(replies([first.clone(), last.clone()])).is_err());
        last["data"]["viewer"]["login"] = json!("Me");
        let mut changed = first.clone();
        changed["data"]["viewer"]["issues"]["totalCount"] = json!(3);
        assert!(collect_created(replies([changed, last.clone()])).is_err());
        last["data"]["viewer"]["issues"]["nodes"][0]["assignees"] = Value::Null;
        assert!(collect_created(replies([first, last])).is_err());
    }

    #[test]
    fn only_requested_metadata_reaches_the_board() {
        let mut item = issue(8);
        let row = project("org/repo", "me", item.clone()).unwrap();
        assert_eq!(row["pr"], 3);
        assert_eq!(row["assignee"], "self");
        assert_eq!(row["labels"], json!(["bug"]));
        assert_eq!(row["branch"], true);
        assert!(!row.to_string().contains("never"));
        item["assignees"]["nodes"] = json!([{"login":"Me"}, {"login":"another"}]);
        assert_eq!(
            project("org/repo", "me", item.clone()).unwrap()["assignee"],
            "other"
        );
        item["assignees"] = Value::Null;
        assert!(project("org/repo", "me", item).is_err());
    }

    #[test]
    fn issue_projection_keeps_the_github_closure_time_only_while_closed() {
        let mut item = issue(8);
        item["closedAt"] = json!("2026-12-26T10:32:53Z");
        item["state"] = json!("CLOSED");
        let closed = project("org/repo", "me", item.clone()).unwrap();
        assert_eq!(closed_at(&closed), Some("2026-12-26T10:32:53Z"));
        item["state"] = json!("OPEN");
        assert_eq!(closed_at(&project("org/repo", "me", item).unwrap()), None);
        assert_eq!(closed_at(&json!({"closed_at":"invalid"})), None);
    }

    #[test]
    fn pr_points_back_to_issue() {
        let pr = json!({
            "__typename": "PullRequest", "number": 3, "title": "PR", "prState": "OPEN",
            "url":"https://github.com/org/repo/pull/3", "labels":{"nodes":[]}, "assignees":{"nodes":[]},
            "closingIssuesReferences":{"nodes":[{"number":8,"state":"OPEN","repository":{"nameWithOwner":"org/repo"}}]}
        });
        let row = project("org/repo", "me", pr).unwrap();
        assert_eq!(row["issue"], 8);
        assert_eq!(row["assignee"], "none");
        assert_eq!(row["kind"], "pr");
    }

    fn repo_page(count: u64, more: bool, nodes: Vec<Value>) -> Value {
        json!({"data":{"viewer":{"login":"me"},"repository":{"issues":{
            "totalCount":count,"nodes":nodes,
            "pageInfo":{"hasNextPage":more,"endCursor":"next"}
        }}}})
    }

    #[test]
    fn checks_disappeared_issues_after_all_pages_and_never_assumes_closure() {
        let rows = collect_repo(
            "org/repo",
            &[8, 9, 10, 11, 10],
            replies([
                repo_page(2, true, vec![issue(8)]),
                repo_page(2, false, vec![issue(8), issue(9)]),
            ]),
            |_, missing| {
                assert_eq!(missing, &[10, 11]);
                Ok(vec![json!({"number":10,"state":"closed"})])
            },
        )
        .unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[2]["number"], 10);
        assert!(read_page(json!({"errors":[{}]})).is_err());
    }

    #[test]
    fn invalid_or_incomplete_pages_never_trigger_missing_issue_lookups() {
        let first = repo_page(2, true, vec![issue(1)]);
        for pages in [
            vec![first.clone()],
            vec![first.clone(), repo_page(2, false, vec![issue(1)])],
            vec![first.clone(), repo_page(3, false, vec![issue(2), issue(3)])],
            vec![first, json!({"errors":[{}]})],
        ] {
            assert!(collect_repo("org/repo", &[3], replies(pages), |_, _| unreachable!()).is_err());
        }
        let mut calls = 0;
        let result = collect_repo(
            "org/repo",
            &[3],
            |_| {
                calls += 1;
                Ok(repo_page(2, true, vec![Value::Null]))
            },
            |_, _| unreachable!(),
        );
        assert!(result.is_err());
        assert_eq!(
            calls, 1,
            "reject invalid items before fetching another page"
        );
    }
}
