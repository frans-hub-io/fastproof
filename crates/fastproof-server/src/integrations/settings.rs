//! The integration parts of the project settings document (`gates`, `notifications`, `vcs`,
//! `issueTrackers`, `fastmock`) with their validation. The settings API (`PUT .../settings`)
//! calls [`validate`] before storing a document.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::secrets::{SecretPurpose, valid_name};

pub const MAX_GATES: usize = 20;
pub const MAX_RULES: usize = 20;
pub const MAX_BASELINES: usize = 5;
pub const MAX_GLOBS: usize = 50;
pub const MAX_NOTIFICATIONS: usize = 20;
pub const MAX_TRACKERS: usize = 10;
pub const MAX_EMAIL_RECIPIENTS: usize = 20;

/// A metric a gate rule checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum Metric {
    /// Failed results (muted ones excluded).
    Failed,
    /// Broken results (muted ones excluded).
    Broken,
    /// Failed or broken results whose series was not failing in the baseline launch.
    NewFailures,
    /// Percent of passed results among executed (total minus skipped), 0 to 100.
    PassRate,
    /// Results flaky within the run.
    Flaky,
    /// Launch duration in seconds.
    Duration,
    /// Unique errors of the launch not seen on the baseline branch (or the launch's own) in
    /// the last 30 days, ignored errors left out (FastProof Analysis).
    NewErrors,
    /// Failed or broken results, not muted, without a defect or with one of group
    /// `toInvestigate` (FastProof Analysis).
    ToInvestigate,
    /// Results that ran: every status except `skipped` (FastProof Analysis).
    Total,
}

impl Metric {
    /// Metrics that only replicas of the analysis level know (written through the analysis
    /// gate).
    pub fn is_analysis(self) -> bool {
        matches!(
            self,
            Metric::NewErrors | Metric::ToInvestigate | Metric::Total
        )
    }

    /// The camelCase name.
    pub fn as_str(self) -> &'static str {
        match self {
            Metric::Failed => "failed",
            Metric::Broken => "broken",
            Metric::NewFailures => "newFailures",
            Metric::PassRate => "passRate",
            Metric::Flaky => "flaky",
            Metric::Duration => "duration",
            Metric::NewErrors => "newErrors",
            Metric::ToInvestigate => "toInvestigate",
            Metric::Total => "total",
        }
    }
}

/// A comparison.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum Op {
    Gt,
    Gte,
    Lt,
    Lte,
}

impl Op {
    pub fn holds(self, actual: f64, expected: f64) -> bool {
        match self {
            Op::Gt => actual > expected,
            Op::Gte => actual >= expected,
            Op::Lt => actual < expected,
            Op::Lte => actual <= expected,
        }
    }
}

/// A rule: it holds when `metric op value`. With `baseline`, `newFailures` compares with the
/// newest finished launch of that branch and the other metrics become the difference to it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GateRule {
    pub metric: Metric,
    pub op: Op,
    pub value: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline: Option<String>,
}

/// A quality gate.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Gate {
    pub name: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Branch globs (`*` matches any text); every branch when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branches: Option<Vec<String>>,
    pub rules: Vec<GateRule>,
}

fn yes() -> bool {
    true
}

/// Which launches a notification is about. Every part that is given must match; within a
/// list of globs one match is enough, while every `attributes` entry must match.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NotificationFilter {
    /// Branch globs (`*` matches any text).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branches: Option<Vec<String>>,
    /// Environment globs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environments: Option<Vec<String>>,
    /// Launch name globs, e.g. `nightly-*`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_names: Option<Vec<String>>,
    /// Launch attributes as `key=value`; the launch needs every one of them (`value` may be a
    /// glob, `key=*` only asks for the key).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attributes: Option<Vec<String>>,
}

impl NotificationFilter {
    /// Whether a launch with these properties passes the filter.
    pub fn matches(
        &self,
        branch: Option<&str>,
        environment: Option<&str>,
        launch_name: &str,
        attributes: &[(String, String)],
    ) -> bool {
        matches_any(&self.branches, branch)
            && matches_any(&self.environments, environment)
            && matches_any(&self.launch_names, Some(launch_name))
            && self.attributes.iter().flatten().all(|a| {
                let (k, v) = a.split_once('=').unwrap_or((a.as_str(), "*"));
                attributes
                    .iter()
                    .any(|(ak, av)| ak == k.trim() && glob_match(v.trim(), av))
            })
    }
}

/// A notification channel.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Notification {
    pub id: String,
    /// `webhook`, `slack`, `teams`, `email` or `telegram`.
    pub kind: String,
    /// `launchFinished`, `gateFailed`, `newFailures`, `manualRunClosed`, `caseReviewRequested`.
    pub on: Vec<String>,
    /// Webhook or Slack URL (no user info or fragment), Telegram chat id, or comma-separated
    /// email addresses. A URL that is itself a credential (a Slack webhook URL) belongs in a
    /// secret (`targetSecretRef`).
    #[serde(default)]
    pub target: String,
    /// Webhook and Slack: a secret (purpose `webhook` or `slack`) holding the URL, instead of
    /// `target`. Teams: the secret (purpose `teams`) holding the workflow URL; required, as
    /// Teams takes no `target`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_secret_ref: Option<String>,
    /// Webhook: the HMAC signing key (purpose `webhook`); Telegram: the bot token (purpose
    /// `telegram`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<NotificationFilter>,
}

/// Merge request comments and commit statuses.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VcsSettings {
    /// `gitlab` or `github`.
    pub provider: String,
    /// GitLab base URL (`https://gitlab.example.com`) or GitHub API URL
    /// (`https://api.github.com`, `https://github.example.com/api/v3`); no user info, query or
    /// fragment.
    pub url: String,
    /// The only repository the token is used for: `group/sub/app` on GitLab, `owner/repo` on
    /// GitHub. A launch whose repository is another one gets no comment or status.
    pub repository: String,
    /// Branch globs: only launches of these branches (the merge request source branch) post.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_branches: Option<Vec<String>>,
    /// A secret with purpose `vcs` bound to the origin of `url`.
    pub token_secret_ref: String,
    #[serde(default = "yes")]
    pub comment: bool,
    #[serde(default = "yes")]
    pub status: bool,
}

/// An issue tracker for links from issue keys and, with `api`, for creating issues from
/// FastProof and reading their state back.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct IssueTracker {
    /// `jira`, `gitlab`, `github` or `azure` (Azure DevOps Boards).
    #[serde(rename = "type")]
    pub tracker: String,
    /// URL with `{key}`, e.g. `https://jira.example.com/browse/{key}`.
    pub url_template: String,
    /// Keys this tracker owns, e.g. `[A-Z][A-Z0-9]+-[0-9]+` (matched in full).
    pub key_regex: String,
    /// Jira only: the numeric id of the project new issues go to (`pid`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    /// Jira only: the numeric id of the issue type of new issues (`issuetype`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue_type_id: Option<String>,
    /// Stable id that tracked issues and the tracker's webhook refer to
    /// (`^[a-z0-9][a-z0-9_-]{0,31}$`); required with `api`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// The tracker's API: create issues from results and clusters and sync their state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api: Option<TrackerApi>,
}

/// The API connection of an issue tracker.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TrackerApi {
    /// Jira site or server base URL (`https://example.atlassian.net`,
    /// `https://jira.example.com`), GitLab base URL, GitHub API URL (`https://api.github.com`,
    /// `https://github.example.com/api/v3`) or Azure DevOps organization URL
    /// (`https://dev.azure.com/example`).
    pub url: String,
    /// Jira only: `cloud` (REST API v3, the default) or `server` (Server and Data Center, REST
    /// API v2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deployment: Option<String>,
    /// `basic` (the secret holds `user:token`) or `bearer`. Defaults: `basic` for Jira Cloud
    /// (`email:api-token`) and Azure DevOps (the secret is the personal access token), `bearer`
    /// for Jira Server/Data Center (a personal access token), GitLab and GitHub.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<String>,
    /// A secret with purpose `tracker` bound to the origin of `url`.
    pub token_secret_ref: String,
    /// Where issues are created: Jira project key (`SHOP`), GitLab project path
    /// (`group/app`), GitHub `owner/repo`, Azure DevOps project name.
    pub project: String,
    /// Jira issue type name or Azure DevOps work item type of new issues (default `Bug`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue_type: Option<String>,
    /// Labels (Jira, GitLab, GitHub) or tags (Azure DevOps) of new issues, at most 10.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub labels: Option<Vec<String>>,
    /// `poll` (the default: open issues are read every `FASTPROOF_TRACKER_POLL_SECONDS`),
    /// `webhook` (the tracker's webhook triggers reads; a daily read as well) or `off`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync: Option<String>,
    /// With `sync: webhook`: a secret with purpose `tracker-webhook` (at least 16 bytes) that
    /// the tracker's webhook proves itself with (GitHub and Jira sign with it, GitLab sends it as its token, Azure DevOps as
    /// the basic authentication password).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub webhook_secret_ref: Option<String>,
    /// Attach image attachments of the result's last attempt (up to 3) to new issues (Jira,
    /// GitLab, Azure DevOps; GitHub has no API for it).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub attach_screenshots: bool,
    /// Title of new issues with `{{placeholders}}` (see the issue trackers guide).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title_template: Option<String>,
    /// Description of new issues with `{{placeholders}}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_template: Option<String>,
    /// Azure DevOps: states that count as closed (default `Closed`, `Done`, `Removed`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_states: Option<Vec<String>>,
}

impl TrackerApi {
    /// `cloud` or `server` for Jira.
    pub fn jira_server(&self) -> bool {
        self.deployment.as_deref() == Some("server")
    }

    /// `poll`, `webhook` or `off`.
    pub fn sync_mode(&self) -> &str {
        self.sync.as_deref().unwrap_or("poll")
    }
}

impl IssueTracker {
    /// The tracker with this id that has an API connection.
    pub fn connected<'a>(trackers: &'a [IssueTracker], id: &str) -> Option<&'a IssueTracker> {
        trackers
            .iter()
            .find(|t| t.api.is_some() && t.id.as_deref() == Some(id))
    }
}

/// `^[a-z0-9][a-z0-9_-]{0,31}$`
pub fn valid_tracker_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 32
        && (id.as_bytes()[0].is_ascii_lowercase() || id.as_bytes()[0].is_ascii_digit())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
}

fn printable(what: &str, v: &str, max: usize) -> Result<(), String> {
    if v.trim().is_empty() || v.len() > max || v.chars().any(char::is_control) {
        return Err(format!("{what} must have 1 to {max} printable bytes"));
    }
    Ok(())
}

impl TrackerApi {
    fn check(&self, tracker: &str) -> Result<(), String> {
        let u = http_url("issueTrackers.api.url", &self.url)?;
        if u.query().is_some() || u.fragment().is_some() || !u.username().is_empty() {
            return Err("issueTrackers.api.url must have no user, query or fragment".into());
        }
        secret_ref(
            "issueTrackers.api.tokenSecretRef",
            &Some(self.token_secret_ref.clone()),
        )?;
        secret_ref(
            "issueTrackers.api.webhookSecretRef",
            &self.webhook_secret_ref,
        )?;
        if let Some(d) = &self.deployment
            && (tracker != "jira" || !matches!(d.as_str(), "cloud" | "server"))
        {
            return Err("issueTrackers.api.deployment is cloud or server, for jira".into());
        }
        if let Some(a) = &self.auth
            && !matches!(a.as_str(), "basic" | "bearer")
        {
            return Err("issueTrackers.api.auth must be basic or bearer".into());
        }
        let p = self.project.as_str();
        let project_ok = match tracker {
            "jira" => {
                !p.is_empty()
                    && p.len() <= 32
                    && p.as_bytes()[0].is_ascii_uppercase()
                    && p.bytes()
                        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
            }
            "gitlab" => {
                (!p.is_empty() && p.len() <= 20 && p.bytes().all(|b| b.is_ascii_digit()))
                    || valid_repository("gitlab", p)
            }
            "github" => valid_repository("github", p),
            _ => {
                !p.trim().is_empty()
                    && p.len() <= 64
                    && !p
                        .chars()
                        .any(|c| c.is_control() || matches!(c, '/' | '\\' | '?' | '#' | '%'))
            }
        };
        if !project_ok {
            return Err(match tracker {
                "jira" => "issueTrackers.api.project must be a Jira project key such as SHOP",
                "gitlab" => {
                    "issueTrackers.api.project must be a GitLab project path (group/app) or id"
                }
                "github" => "issueTrackers.api.project must be owner/repo",
                _ => "issueTrackers.api.project must be an Azure DevOps project name",
            }
            .into());
        }
        if let Some(t) = &self.issue_type {
            if !matches!(tracker, "jira" | "azure") {
                return Err("issueTrackers.api.issueType is for jira and azure".into());
            }
            printable("issueTrackers.api.issueType", t, 64)?;
        }
        if let Some(l) = &self.labels {
            if l.len() > 10 {
                return Err("issueTrackers.api.labels: at most 10".into());
            }
            for x in l {
                printable("issueTrackers.api.labels", x, 50)?;
                if tracker == "jira" && x.contains(' ') {
                    return Err("issueTrackers.api.labels: Jira labels have no spaces".into());
                }
                if x.contains(',') || x.contains(';') {
                    return Err("issueTrackers.api.labels: no , or ;".into());
                }
            }
        }
        match self.sync_mode() {
            "poll" | "off" => {}
            "webhook" => {
                if self.webhook_secret_ref.is_none() {
                    return Err(
                        "issueTrackers.api: sync webhook needs webhookSecretRef (a secret with purpose tracker-webhook)"
                            .into(),
                    );
                }
            }
            _ => return Err("issueTrackers.api.sync must be poll, webhook or off".into()),
        }
        if let Some(t) = &self.title_template {
            super::issue_template::check(t, 255, true)
                .map_err(|e| format!("issueTrackers.api.titleTemplate: {e}"))?;
        }
        if let Some(t) = &self.body_template {
            super::issue_template::check(t, 4096, false)
                .map_err(|e| format!("issueTrackers.api.bodyTemplate: {e}"))?;
        }
        if let Some(c) = &self.closed_states {
            if tracker != "azure" {
                return Err("issueTrackers.api.closedStates is for azure".into());
            }
            if c.is_empty() || c.len() > 10 {
                return Err("issueTrackers.api.closedStates: 1 to 10 states".into());
            }
            for x in c {
                printable("issueTrackers.api.closedStates", x, 64)?;
            }
        }
        Ok(())
    }
}

/// The FastMock instance whose journal is correlated with results.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FastMockSettings {
    /// Admin base URL, e.g. `https://fastmock.example.com:9090`; no user info, query or
    /// fragment.
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_secret_ref: Option<String>,
}

/// The CI that "Rerun failed" and "Rerun selected" trigger.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RerunSettings {
    /// `github` (Actions `workflow_dispatch`), `gitlab` (pipeline trigger) or `webhook`.
    pub provider: String,
    /// GitHub API URL (`https://api.github.com`, or `https://host/api/v3` for GitHub
    /// Enterprise), GitLab base URL (origin only), or the webhook URL. No user info, query or
    /// fragment; GitHub and GitLab take no other path.
    pub url: String,
    /// `owner/repo` (GitHub) or `group/sub/app` (GitLab); not used by a webhook.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    /// GitHub: the workflow file name (`tests.yml`) or id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow: Option<String>,
    /// The branch or tag the workflow or pipeline runs on (GitHub, GitLab); `main` when absent.
    /// It is never taken from the launch, whose branch comes from the uploader.
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "ref")]
    pub git_ref: Option<String>,
    /// A secret with purpose `ci` bound to the origin of `url`: a GitHub token that may
    /// dispatch workflows, a GitLab pipeline trigger token, or an optional bearer token of
    /// the webhook. The secret is also bound to the provider, repository and workflow (the
    /// webhook: its URL) it was written for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_secret_ref: Option<String>,
    /// Webhook only: a secret (purpose `ci`, same scope) used as the key of the HMAC-SHA256
    /// signature in `X-FastProof-Signature` (see the Rerun guide).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signing_secret_ref: Option<String>,
    /// Branch globs a plan's CI dispatch may run on (0 to 20; `*` within a segment, `**`
    /// across `/`). Absent: only `ref`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refs: Option<Vec<String>>,
    /// CI variables a plan's CI dispatch may set, by name (0 to 20).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variables: Option<Vec<fastproof_store::tm::RerunVariable>>,
}

/// Branch globs of `rerun.refs`, at most.
pub const MAX_RERUN_REFS: usize = 20;
/// Variables of `rerun.variables`, at most.
pub const MAX_RERUN_VARIABLES: usize = 20;
/// Allowed values of one variable, at most.
pub const MAX_VARIABLE_VALUES: usize = 50;
/// Bytes of one variable value, at most.
pub const MAX_VARIABLE_VALUE_BYTES: usize = 256;

/// A CI variable value: 1 to [`MAX_VARIABLE_VALUE_BYTES`] bytes without control characters.
pub fn valid_variable_value(v: &str) -> bool {
    !v.is_empty() && v.len() <= MAX_VARIABLE_VALUE_BYTES && !v.chars().any(char::is_control)
}

/// A CI variable name: `^[A-Z][A-Z0-9_]{0,63}$`, not starting with `FASTPROOF_`.
pub fn valid_variable_name(n: &str) -> bool {
    let b = n.as_bytes();
    !b.is_empty()
        && b.len() <= 64
        && b[0].is_ascii_uppercase()
        && b[1..]
            .iter()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || *c == b'_')
        && !n.starts_with("FASTPROOF_")
        && !reserved_variable(n)
}

/// Names that change how the CI or the shell behaves, or print secrets: never allowlisted.
pub fn reserved_variable(n: &str) -> bool {
    const PREFIXES: [&str; 19] = [
        "CI_",
        "GITLAB_",
        "GITHUB_",
        "RUNNER_",
        "ACTIONS_",
        "LD_",
        "DYLD_",
        "BASH_",
        "NODE_",
        "PYTHON",
        "JAVA_",
        "JDK_",
        "GIT_",
        "NPM_CONFIG_",
        "PERL5",
        "RUBY",
        "SSL_CERT_",
        "DOCKER_",
        "KUBE",
    ];
    const NAMES: [&str; 28] = [
        "CI",
        "PATH",
        "ENV",
        "IFS",
        "HOME",
        "SHELL",
        "USER",
        "PS4",
        "PROMPT_COMMAND",
        "SHELLOPTS",
        "TMPDIR",
        "OPTIONS",
        "JAVA_TOOL_OPTIONS",
        "_JAVA_OPTIONS",
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "NO_PROXY",
        "FTP_PROXY",
        "CURL_CA_BUNDLE",
        "REQUESTS_CA_BUNDLE",
        "MAVEN_OPTS",
        "GRADLE_OPTS",
        "GOFLAGS",
        "GOPROXY",
        "TRIGGER_PAYLOAD",
        "TRIGGER_TOKEN",
        "PROXY",
    ];
    NAMES.contains(&n) || PREFIXES.iter().any(|p| n.starts_with(p))
}

/// The integration keys of the settings document.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct IntegrationSettings {
    pub rerun: Option<RerunSettings>,
    pub gates: Vec<Gate>,
    pub notifications: Vec<Notification>,
    pub vcs: Option<VcsSettings>,
    pub issue_trackers: Vec<IssueTracker>,
    pub fastmock: Option<FastMockSettings>,
}

pub const EVENTS: [&str; 6] = [
    "launchFinished",
    "gateFailed",
    "newFailures",
    "manualRunClosed",
    "caseReviewRequested",
    "errorRegressed",
];

fn field<T: serde::de::DeserializeOwned>(
    doc: &serde_json::Value,
    key: &str,
) -> Result<Option<T>, String> {
    match doc.get(key) {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(v) => serde_json::from_value(v.clone())
            .map(Some)
            .map_err(|e| format!("{key}: {e}")),
    }
}

fn http_url(what: &str, u: &str) -> Result<url::Url, String> {
    let p = url::Url::parse(u).map_err(|_| format!("{what} must be a URL"))?;
    if !matches!(p.scheme(), "http" | "https") || p.host_str().is_none() || u.len() > 2048 {
        return Err(format!("{what} must be an http(s) URL with a host"));
    }
    Ok(p)
}

/// An API base URL that credentials are sent to: as [`http_url`], without user info, query or
/// fragment.
fn api_url(what: &str, u: &str) -> Result<url::Url, String> {
    let p = http_url(what, u)?;
    if !p.username().is_empty()
        || p.password().is_some()
        || p.query().is_some()
        || p.fragment().is_some()
    {
        return Err(format!("{what} takes no user info, query or fragment"));
    }
    Ok(p)
}

fn globs(what: &str, g: &Option<Vec<String>>) -> Result<(), String> {
    if let Some(g) = g {
        if g.len() > MAX_GLOBS {
            return Err(format!("{what}: at most {MAX_GLOBS} entries"));
        }
        if g.iter().any(|x| x.is_empty() || x.len() > 256) {
            return Err(format!("{what}: entries have 1 to 256 bytes"));
        }
    }
    Ok(())
}

fn secret_ref(what: &str, r: &Option<String>) -> Result<(), String> {
    match r {
        Some(n) if !valid_name(n) => Err(format!(
            "{what} must name a secret (^[A-Za-z0-9][A-Za-z0-9_.-]{{0,63}}$)"
        )),
        _ => Ok(()),
    }
}

/// Compiles a tracker key regex with size limits, anchored to match whole keys.
pub fn key_regex(re: &str) -> Result<regex::Regex, String> {
    if re.is_empty() || re.len() > 256 {
        return Err("keyRegex must have 1 to 256 bytes".into());
    }
    regex::RegexBuilder::new(&format!("^(?:{re})$"))
        .size_limit(64 * 1024)
        .dfa_size_limit(64 * 1024)
        .build()
        .map_err(|e| format!("keyRegex: {e}"))
}

impl IntegrationSettings {
    /// Reads and validates the integration keys of a settings document.
    pub fn parse(doc: &serde_json::Value) -> Result<Self, String> {
        let s = Self {
            gates: field(doc, "gates")?.unwrap_or_default(),
            notifications: field(doc, "notifications")?.unwrap_or_default(),
            vcs: field(doc, "vcs")?,
            issue_trackers: field(doc, "issueTrackers")?.unwrap_or_default(),
            fastmock: field(doc, "fastmock")?,
            rerun: field(doc, "rerun")?,
        };
        s.check()?;
        Ok(s)
    }

    fn check(&self) -> Result<(), String> {
        if self.gates.len() > MAX_GATES {
            return Err(format!("gates: at most {MAX_GATES}"));
        }
        let mut baselines = BTreeSet::new();
        let mut names = BTreeSet::new();
        for g in &self.gates {
            if g.name.trim().is_empty() || g.name.len() > 100 {
                return Err("gates: name must have 1 to 100 bytes".into());
            }
            if !names.insert(g.name.as_str()) {
                return Err(format!("gates: duplicate name {:?}", g.name));
            }
            globs("gates.branches", &g.branches)?;
            if g.rules.is_empty() || g.rules.len() > MAX_RULES {
                return Err(format!("gates.rules: 1 to {MAX_RULES} rules per gate"));
            }
            for r in &g.rules {
                if !r.value.is_finite() {
                    return Err("gates.rules.value must be a number".into());
                }
                if let Some(b) = &r.baseline {
                    if b.is_empty() || b.len() > 256 {
                        return Err("gates.rules.baseline must have 1 to 256 bytes".into());
                    }
                    baselines.insert(b.as_str());
                }
            }
        }
        if baselines.len() > MAX_BASELINES {
            return Err(format!("gates: at most {MAX_BASELINES} distinct baselines"));
        }
        if self.notifications.len() > MAX_NOTIFICATIONS {
            return Err(format!("notifications: at most {MAX_NOTIFICATIONS}"));
        }
        let mut ids = BTreeSet::new();
        for n in &self.notifications {
            if !valid_name(&n.id) {
                return Err("notifications.id must match ^[A-Za-z0-9][A-Za-z0-9_.-]{0,63}$".into());
            }
            if !ids.insert(n.id.as_str()) {
                return Err(format!("notifications: duplicate id {:?}", n.id));
            }
            if n.on.is_empty() || n.on.iter().any(|e| !EVENTS.contains(&e.as_str())) {
                return Err(
                    "notifications.on: one or more of launchFinished, gateFailed, newFailures, manualRunClosed, caseReviewRequested, errorRegressed"
                        .into(),
                );
            }
            secret_ref("notifications.secretRef", &n.secret_ref)?;
            secret_ref("notifications.targetSecretRef", &n.target_secret_ref)?;
            if let Some(f) = &n.filter {
                globs("notifications.filter.branches", &f.branches)?;
                globs("notifications.filter.environments", &f.environments)?;
                globs("notifications.filter.launchNames", &f.launch_names)?;
                globs("notifications.filter.attributes", &f.attributes)?;
                if f.attributes.iter().flatten().any(|a| {
                    a.split_once('=')
                        .is_none_or(|(k, v)| k.trim().is_empty() || v.trim().is_empty())
                }) {
                    return Err(
                        "notifications.filter.attributes: entries are key=value (value may be a glob)"
                            .into(),
                    );
                }
            }
            if n.target_secret_ref.is_some()
                && !matches!(n.kind.as_str(), "webhook" | "slack" | "teams")
            {
                return Err("notifications.targetSecretRef is for webhook, slack and teams".into());
            }
            match n.kind.as_str() {
                "teams" => {
                    if !n.target.trim().is_empty() {
                        return Err(
                            "teams notifications: the workflow URL is a credential; store it in a secret with purpose teams and refer to it with targetSecretRef (target is not accepted)"
                                .into(),
                        );
                    }
                    if n.target_secret_ref.is_none() {
                        return Err(
                            "teams notifications need targetSecretRef (a secret with purpose teams holding the workflow URL)"
                                .into(),
                        );
                    }
                    if n.secret_ref.is_some() {
                        return Err("teams notifications: secretRef is not used".into());
                    }
                }
                "webhook" | "slack" => {
                    match (&n.target_secret_ref, n.target.trim().is_empty()) {
                        (Some(_), true) => {}
                        (None, false) => {
                            let u = http_url("notifications.target", &n.target)?;
                            if !u.username().is_empty()
                                || u.password().is_some()
                                || u.fragment().is_some()
                            {
                                return Err(
                                    "notifications.target takes no user info or fragment".into()
                                );
                            }
                        }
                        (Some(_), false) => {
                            return Err(
                                "notifications: give target or targetSecretRef, not both".into()
                            );
                        }
                        (None, true) => {
                            return Err(format!(
                                "{} notifications need target or targetSecretRef",
                                n.kind
                            ));
                        }
                    }
                    if n.kind == "slack" && n.secret_ref.is_some() {
                        return Err(
                            "slack notifications: keep the webhook URL in targetSecretRef (secretRef is not used)"
                                .into(),
                        );
                    }
                }
                "telegram" => {
                    if n.secret_ref.is_none() {
                        return Err("telegram notifications need secretRef (the bot token)".into());
                    }
                    let t = n.target.trim();
                    let ok = !t.is_empty()
                        && t.len() <= 64
                        && (t
                            .trim_start_matches('-')
                            .bytes()
                            .all(|b| b.is_ascii_digit())
                            || (t.starts_with('@')
                                && t[1..]
                                    .bytes()
                                    .all(|b| b.is_ascii_alphanumeric() || b == b'_')));
                    if !ok {
                        return Err(
                            "telegram notifications: target is a chat id or @channel".into()
                        );
                    }
                }
                "email" => {
                    let list: Vec<&str> = n.target.split(',').map(str::trim).collect();
                    if list.is_empty() || list.len() > MAX_EMAIL_RECIPIENTS {
                        return Err(format!(
                            "email notifications: 1 to {MAX_EMAIL_RECIPIENTS} addresses"
                        ));
                    }
                    for a in list {
                        if a.parse::<lettre::Address>().is_err() {
                            return Err(format!("email notifications: invalid address {a:?}"));
                        }
                    }
                }
                _ => {
                    return Err(
                        "notifications.kind must be webhook, slack, teams, email or telegram"
                            .into(),
                    );
                }
            }
        }
        if let Some(v) = &self.vcs {
            if !matches!(v.provider.as_str(), "gitlab" | "github") {
                return Err("vcs.provider must be gitlab or github".into());
            }
            api_url("vcs.url", &v.url)?;
            secret_ref("vcs.tokenSecretRef", &Some(v.token_secret_ref.clone()))?;
            if !valid_repository(&v.provider, &v.repository) {
                return Err(
                    "vcs.repository must be the project path: group/sub/app (GitLab) or owner/repo (GitHub)"
                        .into(),
                );
            }
            globs("vcs.sourceBranches", &v.source_branches)?;
        }
        if self.issue_trackers.len() > MAX_TRACKERS {
            return Err(format!("issueTrackers: at most {MAX_TRACKERS}"));
        }
        let mut tracker_ids = BTreeSet::new();
        for t in &self.issue_trackers {
            if !matches!(t.tracker.as_str(), "jira" | "gitlab" | "github" | "azure") {
                return Err("issueTrackers.type must be jira, gitlab, github or azure".into());
            }
            if let Some(id) = &t.id {
                if !valid_tracker_id(id) {
                    return Err("issueTrackers.id must match ^[a-z0-9][a-z0-9_-]{0,31}$".into());
                }
                if !tracker_ids.insert(id.clone()) {
                    return Err(format!("issueTrackers: id {id:?} is used twice"));
                }
            }
            if let Some(api) = &t.api {
                if t.id.is_none() {
                    return Err("issueTrackers: a tracker with api needs an id".into());
                }
                api.check(&t.tracker)?;
            }
            if !t.url_template.contains("{key}") {
                return Err("issueTrackers.urlTemplate must contain {key}".into());
            }
            http_url(
                "issueTrackers.urlTemplate",
                &t.url_template.replace("{key}", "KEY-1"),
            )?;
            key_regex(&t.key_regex)?;
            for (what, v) in [
                ("issueTrackers.projectId", &t.project_id),
                ("issueTrackers.issueTypeId", &t.issue_type_id),
            ] {
                if let Some(v) = v
                    && (v.is_empty() || v.len() > 20 || !v.bytes().all(|b| b.is_ascii_digit()))
                {
                    return Err(format!("{what} is a numeric Jira id of 1 to 20 digits"));
                }
            }
        }
        if let Some(f) = &self.fastmock {
            api_url("fastmock.url", &f.url)?;
            secret_ref("fastmock.tokenSecretRef", &f.token_secret_ref)?;
        }
        if let Some(r) = &self.rerun {
            r.check()?;
        }
        Ok(())
    }
}

impl RerunSettings {
    /// What a `ci` secret is bound to: provider, repository and workflow (the webhook: its
    /// URL). A settings change that alters it needs the secret written again.
    pub fn scope(&self) -> String {
        match self.provider.as_str() {
            "github" => format!(
                "github:{}:{}",
                self.repository.as_deref().unwrap_or_default(),
                self.workflow.as_deref().unwrap_or_default()
            ),
            "gitlab" => format!("gitlab:{}", self.repository.as_deref().unwrap_or_default()),
            _ => format!("webhook:{}", self.url.trim_end_matches('/')),
        }
    }

    fn check(&self) -> Result<(), String> {
        if !matches!(self.provider.as_str(), "github" | "gitlab" | "webhook") {
            return Err("rerun.provider must be github, gitlab or webhook".into());
        }
        let u = http_url("rerun.url", &self.url)?;
        if !u.username().is_empty()
            || u.password().is_some()
            || u.query().is_some()
            || u.fragment().is_some()
        {
            return Err("rerun.url takes no user info, query or fragment".into());
        }
        match (self.provider.as_str(), u.path().trim_end_matches('/')) {
            ("github", "" | "/api/v3") | ("gitlab", "") | ("webhook", _) => {}
            ("github", _) => {
                return Err("rerun.url for github is the API origin, or <origin>/api/v3".into());
            }
            _ => return Err("rerun.url for gitlab is the origin only".into()),
        }
        secret_ref("rerun.tokenSecretRef", &self.token_secret_ref)?;
        secret_ref("rerun.signingSecretRef", &self.signing_secret_ref)?;
        if self.signing_secret_ref.is_some() && self.provider != "webhook" {
            return Err("rerun.signingSecretRef is for webhook".into());
        }
        let word = |what: &str, v: &Option<String>, max: usize| match v {
            Some(v)
                if v.is_empty()
                    || v.len() > max
                    || !v.bytes().all(|b| {
                        b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/')
                    })
                    || v.contains("..") =>
            {
                Err(format!("{what}: 1 to {max} letters, digits, - _ . /"))
            }
            _ => Ok(()),
        };
        word("rerun.ref", &self.git_ref, 200)?;
        word("rerun.workflow", &self.workflow, 200)?;
        match self.provider.as_str() {
            "webhook" => {
                if self.repository.is_some() || self.workflow.is_some() || self.git_ref.is_some() {
                    return Err("rerun: a webhook takes only url and tokenSecretRef".into());
                }
            }
            p => {
                let Some(repo) = &self.repository else {
                    return Err(format!("rerun.repository is required for {p}"));
                };
                if !valid_repository(p, repo) {
                    return Err(
                        "rerun.repository must be the project path: group/sub/app (GitLab) or owner/repo (GitHub)"
                            .into(),
                    );
                }
                if p == "github" && self.workflow.is_none() {
                    return Err("rerun.workflow is required for github".into());
                }
                if p == "gitlab" {
                    if self.workflow.is_some() {
                        return Err("rerun.workflow is for github".into());
                    }
                    if self.token_secret_ref.is_none() {
                        return Err("rerun.tokenSecretRef (a pipeline trigger token) is required for gitlab".into());
                    }
                }
                if p == "github" && self.token_secret_ref.is_none() {
                    return Err("rerun.tokenSecretRef is required for github".into());
                }
            }
        }
        self.check_plan_fields()
    }

    /// `refs` and `variables` (§4.4 of the TM next contract).
    fn check_plan_fields(&self) -> Result<(), String> {
        if let Some(refs) = &self.refs {
            if refs.len() > MAX_RERUN_REFS {
                return Err(format!("rerun.refs: at most {MAX_RERUN_REFS} patterns"));
            }
            for r in refs {
                fastproof_store::analysis::settings::check_branch_glob(r)
                    .map_err(|e| format!("rerun.refs: {e}"))?;
            }
        }
        if let Some(vars) = &self.variables {
            if vars.len() > MAX_RERUN_VARIABLES {
                return Err(format!(
                    "rerun.variables: at most {MAX_RERUN_VARIABLES} variables"
                ));
            }
            let mut names = std::collections::HashSet::new();
            for v in vars {
                if !valid_variable_name(&v.name) {
                    return Err(format!(
                        "rerun.variables: {:?} must match ^[A-Z][A-Z0-9_]{{0,63}}$ and not start with FASTPROOF_",
                        v.name
                    ));
                }
                if !names.insert(v.name.as_str()) {
                    return Err(format!("rerun.variables: {} is listed twice", v.name));
                }
                if let Some(values) = &v.values {
                    if values.is_empty() || values.len() > MAX_VARIABLE_VALUES {
                        return Err(format!(
                            "rerun.variables.{}.values: 1 to {MAX_VARIABLE_VALUES} values",
                            v.name
                        ));
                    }
                    if values.iter().any(|x| !valid_variable_value(x)) {
                        return Err(format!(
                            "rerun.variables.{}.values: 1 to {MAX_VARIABLE_VALUE_BYTES} bytes without control characters",
                            v.name
                        ));
                    }
                }
                if let Some(d) = &v.default {
                    if !valid_variable_value(d) {
                        return Err(format!(
                            "rerun.variables.{}.default: 1 to {MAX_VARIABLE_VALUE_BYTES} bytes without control characters",
                            v.name
                        ));
                    }
                    if v.values.as_ref().is_some_and(|vs| !vs.contains(d)) {
                        return Err(format!(
                            "rerun.variables.{}.default must be one of its values",
                            v.name
                        ));
                    }
                }
                if v.description
                    .as_ref()
                    .is_some_and(|d| d.len() > 200 || d.chars().any(char::is_control))
                {
                    return Err(format!(
                        "rerun.variables.{}.description: at most 200 bytes without control characters",
                        v.name
                    ));
                }
            }
        }
        Ok(())
    }
}

/// Whether `path` is a repository path of the provider: segments of letters, digits, `-`, `_`
/// and `.` (not `.` or `..`), two or more for GitLab, exactly two for GitHub.
pub fn valid_repository(provider: &str, path: &str) -> bool {
    let parts: Vec<&str> = path.split('/').collect();
    path.len() <= 512
        && parts.len() >= 2
        && (provider != "github" || parts.len() == 2)
        && parts.iter().all(|p| {
            !p.is_empty()
                && *p != "."
                && *p != ".."
                && p.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        })
}

/// A secret the settings refer to: name, purpose and the URL it is sent to (`None` when the
/// secret is itself the URL, or the URL is in another secret).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecretUse {
    pub name: String,
    pub purpose: SecretPurpose,
    pub destination: Option<String>,
    pub scope: Option<String>,
}

impl IntegrationSettings {
    /// Every secret reference with its purpose and destination.
    pub fn secret_uses(&self) -> Vec<SecretUse> {
        let mut out = Vec::new();
        let mut add_scoped = |name: &str, purpose, destination: Option<String>, scope| {
            out.push(SecretUse {
                name: name.to_string(),
                purpose,
                destination,
                scope,
            })
        };
        let mut add = |name: &str, purpose, destination: Option<String>| {
            add_scoped(name, purpose, destination, None)
        };
        for n in &self.notifications {
            let purpose = match n.kind.as_str() {
                "webhook" => SecretPurpose::Webhook,
                "slack" => SecretPurpose::Slack,
                "teams" => SecretPurpose::Teams,
                "telegram" => SecretPurpose::Telegram,
                _ => continue,
            };
            if let Some(t) = &n.target_secret_ref {
                add(t, purpose, None);
            }
            if let Some(k) = &n.secret_ref {
                let dest = (n.kind == "webhook" && n.target_secret_ref.is_none())
                    .then(|| n.target.clone());
                add(k, purpose, dest);
            }
        }
        if let Some(v) = &self.vcs {
            add(&v.token_secret_ref, SecretPurpose::Vcs, Some(v.url.clone()));
        }
        for t in &self.issue_trackers {
            if let Some(a) = &t.api {
                add(
                    &a.token_secret_ref,
                    SecretPurpose::Tracker,
                    Some(a.url.clone()),
                );
                if let Some(w) = &a.webhook_secret_ref {
                    add(w, SecretPurpose::TrackerHook, None);
                }
            }
        }
        if let Some(f) = &self.fastmock
            && let Some(t) = &f.token_secret_ref
        {
            add(t, SecretPurpose::Fastmock, Some(f.url.clone()));
        }
        if let Some(r) = &self.rerun {
            for t in [&r.token_secret_ref, &r.signing_secret_ref]
                .into_iter()
                .flatten()
            {
                add_scoped(t, SecretPurpose::Ci, Some(r.url.clone()), Some(r.scope()));
            }
        }
        out
    }
}

/// The URL-valued fields of a settings document, by a stable name (`vcs.url`,
/// `notifications[hook].target`, ...), with user info, query and fragment left out.
fn url_fields(doc: &serde_json::Value) -> std::collections::BTreeMap<String, String> {
    let mut out = std::collections::BTreeMap::new();
    let clean = |s: &str| match url::Url::parse(s) {
        Ok(mut u) => {
            let _ = u.set_username("");
            let _ = u.set_password(None);
            u.set_query(None);
            u.set_fragment(None);
            u.to_string()
        }
        Err(_) => s.chars().take(256).collect(),
    };
    let text = |v: &serde_json::Value, k: &str| v.get(k).and_then(|x| x.as_str()).map(clean);
    for k in ["vcs", "fastmock", "rerun"] {
        if let Some(v) = doc.get(k) {
            if let Some(u) = text(v, "url") {
                out.insert(format!("{k}.url"), u);
            }
            if let Some(r) = v.get("repository").and_then(|x| x.as_str()) {
                out.insert(format!("{k}.repository"), r.chars().take(512).collect());
            }
        }
    }
    for n in doc
        .get("notifications")
        .and_then(|x| x.as_array())
        .into_iter()
        .flatten()
    {
        let id = n.get("id").and_then(|x| x.as_str()).unwrap_or_default();
        if matches!(
            n.get("kind").and_then(|x| x.as_str()),
            Some("webhook" | "slack")
        ) && let Some(u) = text(n, "target").filter(|u| !u.is_empty())
        {
            out.insert(format!("notifications[{id}].target"), u);
        }
    }
    for (i, t) in doc
        .get("issueTrackers")
        .and_then(|x| x.as_array())
        .into_iter()
        .flatten()
        .enumerate()
    {
        if let Some(u) = t.get("urlTemplate").and_then(|x| x.as_str()) {
            out.insert(
                format!("issueTrackers[{i}].urlTemplate"),
                u.chars().take(512).collect(),
            );
        }
        if let Some(u) = t.get("api").and_then(|a| text(a, "url")) {
            out.insert(format!("issueTrackers[{i}].api.url"), u);
        }
    }
    out
}

/// The URL fields that a settings change adds, changes or removes, with the old and the new
/// value, for the audit log.
pub fn url_changes(old: &serde_json::Value, new: &serde_json::Value) -> Vec<serde_json::Value> {
    let (a, b) = (url_fields(old), url_fields(new));
    let keys: BTreeSet<&String> = a.keys().chain(b.keys()).collect();
    keys.into_iter()
        .filter(|k| a.get(*k) != b.get(*k))
        .take(100)
        .map(|k| serde_json::json!({"field": k, "old": a.get(k), "new": b.get(k)}))
        .collect()
}

/// Hides what a caller without `settings:write` should not see: notification targets (URLs
/// that may carry tokens, chat ids, addresses) and the VCS and FastMock URLs.
pub fn redact(doc: &mut fastproof_store::analysis::settings::ProjectSettings) {
    for n in &mut doc.notifications {
        if let Some(o) = n.as_object_mut() {
            o.insert("target".into(), serde_json::json!(""));
            o.insert("redacted".into(), serde_json::json!(true));
        }
    }
    for t in &mut doc.issue_trackers {
        if let Some(o) = t.get_mut("api").and_then(|a| a.as_object_mut()) {
            o.insert("url".into(), serde_json::json!(""));
            o.insert("redacted".into(), serde_json::json!(true));
        }
    }
    if let Some(o) = doc.fastmock.as_mut().and_then(|f| f.as_object_mut()) {
        o.insert("url".into(), serde_json::json!(""));
        o.insert("redacted".into(), serde_json::json!(true));
    }
    for k in ["vcs", "rerun"] {
        if let Some(o) = doc.other.get_mut(k).and_then(|v| v.as_object_mut()) {
            o.insert("url".into(), serde_json::json!(""));
            o.insert("redacted".into(), serde_json::json!(true));
        }
    }
}

/// Checks the secrets the settings refer to against their stored purpose and origin, so a
/// settings change that would send a secret to another origin is refused when it is saved.
/// A secret that does not exist yet may be written later; using it is checked again.
pub async fn check_secret_uses(
    st: &crate::state::AppState,
    project_id: uuid::Uuid,
    doc: &serde_json::Value,
) -> Result<(), String> {
    let settings = IntegrationSettings::parse(doc)?;
    let uses = settings.secret_uses();
    if uses.is_empty() {
        return Ok(());
    }
    let metas = st
        .store
        .secret_names(project_id)
        .await
        .map_err(|_| "reading the project secrets failed".to_string())?;
    for u in uses {
        let Some(m) = metas.iter().find(|m| m.name == u.name) else {
            continue;
        };
        super::check_binding(
            &u.name,
            m.purpose.as_deref(),
            m.origin.as_deref(),
            u.purpose,
            u.destination.as_deref(),
        )
        .map_err(|e| e.0)?;
        super::check_scope(&u.name, u.purpose, m.scope.as_deref(), u.scope.as_deref())
            .map_err(|e| e.0)?;
    }
    Ok(())
}

/// What a tracker token is used for: the tracker id with its type, deployment, authentication,
/// project, issue type, API URL and secrets, by tracker id (for the audit log and for
/// [`check_tracker_rebinds`]).
fn tracker_targets(
    doc: &serde_json::Value,
) -> std::collections::BTreeMap<String, serde_json::Value> {
    let mut out = std::collections::BTreeMap::new();
    for (i, t) in doc
        .get("issueTrackers")
        .and_then(|x| x.as_array())
        .into_iter()
        .flatten()
        .enumerate()
    {
        let Some(api) = t.get("api").filter(|a| a.is_object()) else {
            continue;
        };
        let id = t
            .get("id")
            .and_then(|x| x.as_str())
            .map(str::to_string)
            .unwrap_or_else(|| format!("#{i}"));
        let f = |k: &str| api.get(k).cloned().unwrap_or(serde_json::Value::Null);
        out.insert(
            id,
            serde_json::json!({"type": t.get("type"), "deployment": f("deployment"), "auth": f("auth"),
                "project": f("project"), "issueType": f("issueType"), "url": f("url"),
                "tokenSecretRef": f("tokenSecretRef"), "webhookSecretRef": f("webhookSecretRef")}),
        );
    }
    out
}

/// The tracker connections a settings change adds, changes or removes, with the old and the new
/// target, for the audit log (`project.settings.trackers`).
pub fn tracker_changes(old: &serde_json::Value, new: &serde_json::Value) -> Vec<serde_json::Value> {
    let (a, b) = (tracker_targets(old), tracker_targets(new));
    let keys: BTreeSet<&String> = a.keys().chain(b.keys()).collect();
    keys.into_iter()
        .filter(|k| a.get(*k) != b.get(*k))
        .take(MAX_TRACKERS * 2)
        .map(|k| serde_json::json!({"tracker": k, "old": a.get(k), "new": b.get(k)}))
        .collect()
}

/// How long after writing a tracker token it may be pointed at a new target.
pub const REBIND_WINDOW_MINUTES: i64 = 60;

/// A tracker token stays with the target it was configured for: pointing a token at another
/// tracker type, deployment, authentication, project or API URL (or using it for a tracker
/// that had another target before) needs the token written again first, within
/// [`REBIND_WINDOW_MINUTES`], so a settings writer who never sees the token cannot move it to
/// another project on the same host. The VCS token stays with its provider, URL and repository the same way.
pub async fn check_tracker_rebinds(
    st: &crate::state::AppState,
    project_id: uuid::Uuid,
    old: &serde_json::Value,
    new: &serde_json::Value,
) -> Result<(), String> {
    let target = |v: &serde_json::Value| {
        let mut t = v.clone();
        if let Some(o) = t.as_object_mut() {
            o.remove("issueType");
            o.remove("webhookSecretRef");
        }
        t
    };
    let before = tracker_targets(old);
    let after = tracker_targets(new);
    let mut metas = None;
    for t in after.values() {
        let Some(secret) = t.get("tokenSecretRef").and_then(|x| x.as_str()) else {
            continue;
        };
        let kept = before.values().any(|o| {
            o.get("tokenSecretRef").and_then(|x| x.as_str()) == Some(secret)
                && target(o) == target(t)
        });
        if kept {
            continue;
        }
        if metas.is_none() {
            metas = Some(
                st.store
                    .secret_names(project_id)
                    .await
                    .map_err(|_| "reading the project secrets failed".to_string())?,
            );
        }
        let fresh = metas
            .as_ref()
            .and_then(|m| m.iter().find(|m| m.name == secret))
            .is_some_and(|m| {
                chrono::Utc::now() - m.updated_at < chrono::Duration::minutes(REBIND_WINDOW_MINUTES)
            });
        if !fresh {
            return Err(format!(
                "the tracker token {secret:?} is configured for another tracker, project or URL: write the secret again, then save these settings within {REBIND_WINDOW_MINUTES} minutes"
            ));
        }
    }
    // The VCS token posts comments and statuses on `vcs.repository`; its secret is bound only to
    // the origin of `vcs.url`, so another repository on the same host needs the secret written again.
    if let Some(v) = new.get("vcs").filter(|v| v.is_object())
        && let Some(secret) = v.get("tokenSecretRef").and_then(|x| x.as_str())
    {
        let target = |v: &serde_json::Value| {
            ["provider", "url", "repository"].map(|k| v.get(k).cloned().unwrap_or_default())
        };
        let kept = old.get("vcs").is_some_and(|o| {
            o.get("tokenSecretRef").and_then(|x| x.as_str()) == Some(secret)
                && target(o) == target(v)
        });
        if !kept {
            let metas = match metas {
                Some(m) => m,
                None => st
                    .store
                    .secret_names(project_id)
                    .await
                    .map_err(|_| "reading the project secrets failed".to_string())?,
            };
            let fresh = metas.iter().find(|m| m.name == secret).is_some_and(|m| {
                chrono::Utc::now() - m.updated_at < chrono::Duration::minutes(REBIND_WINDOW_MINUTES)
            });
            if !fresh {
                return Err(format!(
                    "the VCS token {secret:?} is configured for another provider, URL or repository: write the secret again, then save these settings within {REBIND_WINDOW_MINUTES} minutes"
                ));
            }
        }
    }
    Ok(())
}

/// Validates the integration keys of a settings document (for the settings API).
pub fn validate(doc: &serde_json::Value) -> Result<(), String> {
    IntegrationSettings::parse(doc).map(|_| ())
}

/// `*` matches any text (including none); everything else literally.
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let p = pattern.as_bytes();
    let t = text.as_bytes();
    let (mut pi, mut ti) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while ti < t.len() {
        if pi < p.len() && p[pi] == b'*' {
            star = Some((pi, ti));
            pi += 1;
        } else if pi < p.len() && p[pi] == t[ti] {
            pi += 1;
            ti += 1;
        } else if let Some((sp, st)) = star {
            pi = sp + 1;
            ti = st + 1;
            star = Some((sp, st + 1));
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

/// Whether a value matches any of the globs (`None`: no restriction).
/// Whether `value` matches one of the globs; no globs (absent or an empty list) match everything.
pub fn matches_any(globs: &Option<Vec<String>>, value: Option<&str>) -> bool {
    match globs {
        None => true,
        Some(g) if g.is_empty() => true,
        Some(g) => value.is_some_and(|v| g.iter().any(|p| glob_match(p, v))),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn globs_match() {
        assert!(
            matches_any(&Some(vec![]), Some("main")),
            "an empty list is no filter"
        );
        assert!(matches_any(&Some(vec![]), None));
        assert!(!matches_any(&Some(vec!["release/*".into()]), Some("main")));
        assert!(glob_match("*", ""));
        assert!(glob_match("release/*", "release/1.2"));
        assert!(!glob_match("release/*", "main"));
        assert!(glob_match("*-hotfix", "x-hotfix"));
        assert!(glob_match("a*b*c", "aXbYc"));
        assert!(!glob_match("a*b*c", "aXbY"));
        assert!(glob_match("main", "main"));
        assert!(matches_any(&None, None));
        assert!(!matches_any(&Some(vec!["main".into()]), None));
    }

    #[test]
    fn urls_that_carry_credentials_have_no_user_query_or_fragment() {
        let vcs = |url: &str| json!({"vcs": {"provider": "gitlab", "url": url, "tokenSecretRef": "t", "repository": "g/app"}});
        let fastmock = |url: &str| json!({"fastmock": {"url": url}});
        let hook = |url: &str| json!({"notifications": [{"id": "h", "kind": "webhook", "on": ["launchFinished"], "target": url}]});
        for ok in [
            vcs("https://gitlab.example.com"),
            vcs("https://example.com/gitlab"),
            fastmock("http://fastmock.example.com:8080"),
            hook("https://hooks.example.com/x?key=1"),
        ] {
            assert!(IntegrationSettings::parse(&ok).is_ok(), "{ok}");
        }
        for (bad, what) in [
            (vcs("https://u:p@gitlab.example.com"), "vcs.url"),
            (vcs("https://gitlab.example.com/?x=1"), "vcs.url"),
            (vcs("https://gitlab.example.com/#x"), "vcs.url"),
            (
                fastmock("http://fastmock.example.com/other?x="),
                "fastmock.url",
            ),
            (fastmock("http://user@fastmock.example.com"), "fastmock.url"),
            (
                hook("https://u:p@hooks.example.com/x"),
                "notifications.target",
            ),
            (
                hook("https://hooks.example.com/x#y"),
                "notifications.target",
            ),
        ] {
            let e = IntegrationSettings::parse(&bad).unwrap_err();
            assert!(e.starts_with(what), "{bad}: {e}");
        }
    }

    #[test]
    fn parses_and_rejects() {
        let doc = json!({
            "flaky": {"historyDepth": 10},
            "gates": [{"name": "default", "branches": ["main", "release/*"], "rules": [
                {"metric": "failed", "op": "lte", "value": 0},
                {"metric": "newFailures", "op": "lte", "value": 0, "baseline": "main"},
                {"metric": "passRate", "op": "gte", "value": 95}
            ]}],
            "notifications": [
                {"id": "hook", "kind": "webhook", "on": ["launchFinished"], "target": "https://hooks.example.com/fp", "secretRef": "hook-key"},
                {"id": "chat", "kind": "telegram", "on": ["gateFailed"], "target": "-100123", "secretRef": "tg"},
                {"id": "mail", "kind": "email", "on": ["newFailures"], "target": "qa@example.com, dev@example.com"},
                {"id": "sl", "kind": "slack", "on": ["gateFailed"], "targetSecretRef": "slack-url"},
                {"id": "hidden", "kind": "webhook", "on": ["gateFailed"], "targetSecretRef": "hook-url", "secretRef": "hook-key"},
                {"id": "ms", "kind": "teams", "on": ["gateFailed"], "targetSecretRef": "teams-url",
                 "filter": {"launchNames": ["nightly-*"], "attributes": ["trigger=schedule", "suite=*"]}}
            ],
            "vcs": {"provider": "gitlab", "url": "https://gitlab.example.com", "repository": "group/app", "tokenSecretRef": "gl",
                    "sourceBranches": ["main", "feature/*"]},
            "issueTrackers": [{"type": "jira", "urlTemplate": "https://jira.example.com/browse/{key}", "keyRegex": "[A-Z]+-[0-9]+"}],
            "fastmock": {"url": "https://fastmock.example.com:9090", "tokenSecretRef": "fm"}
        });
        let s = IntegrationSettings::parse(&doc).unwrap();
        assert_eq!(s.gates[0].rules.len(), 3);
        assert!(s.gates[0].enabled);
        assert!(s.vcs.as_ref().unwrap().comment);
        for (k, v) in [
            ("gates", json!([{"name": "g", "rules": []}])),
            (
                "gates",
                json!([{"name": "g", "rules": [{"metric": "speed", "op": "gt", "value": 1}]}]),
            ),
            (
                "gates",
                json!([{"name": "g", "rules": [{"metric": "failed", "op": "gt", "value": 1, "x": 1}]}]),
            ),
            (
                "notifications",
                json!([{"id": "a", "kind": "pager", "on": ["launchFinished"], "target": "x"}]),
            ),
            (
                "notifications",
                json!([{"id": "a", "kind": "webhook", "on": ["started"], "target": "https://x.example.com"}]),
            ),
            (
                "notifications",
                json!([{"id": "a", "kind": "webhook", "on": ["launchFinished"], "target": "file:///etc/passwd"}]),
            ),
            (
                "notifications",
                json!([{"id": "a", "kind": "telegram", "on": ["launchFinished"], "target": "1"}]),
            ),
            (
                "notifications",
                json!([{"id": "a", "kind": "email", "on": ["launchFinished"], "target": "not-an-address"}]),
            ),
            (
                "vcs",
                json!({"provider": "bitbucket", "url": "https://x.example.com", "repository": "a/b", "tokenSecretRef": "t"}),
            ),
            (
                "vcs",
                json!({"provider": "gitlab", "url": "https://x.example.com", "tokenSecretRef": "t"}),
            ),
            (
                "vcs",
                json!({"provider": "gitlab", "url": "https://x.example.com", "repository": "app", "tokenSecretRef": "t"}),
            ),
            (
                "vcs",
                json!({"provider": "github", "url": "https://x.example.com", "repository": "a/b/c", "tokenSecretRef": "t"}),
            ),
            (
                "vcs",
                json!({"provider": "gitlab", "url": "https://x.example.com", "repository": "a/../b", "tokenSecretRef": "t"}),
            ),
            (
                "notifications",
                json!([{"id": "a", "kind": "slack", "on": ["launchFinished"], "secretRef": "s"}]),
            ),
            (
                "notifications",
                json!([{"id": "a", "kind": "webhook", "on": ["launchFinished"], "target": "https://x.example.com", "targetSecretRef": "u"}]),
            ),
            (
                "notifications",
                json!([{"id": "a", "kind": "webhook", "on": ["launchFinished"]}]),
            ),
            (
                "notifications",
                json!([{"id": "a", "kind": "email", "on": ["launchFinished"], "target": "qa@example.com", "targetSecretRef": "u"}]),
            ),
            (
                "issueTrackers",
                json!([{"type": "jira", "urlTemplate": "https://j.example.com/", "keyRegex": "X"}]),
            ),
            (
                "issueTrackers",
                json!([{"type": "jira", "urlTemplate": "https://j.example.com/{key}", "keyRegex": "("}]),
            ),
            ("fastmock", json!({"url": "fastmock:9090"})),
            (
                "notifications",
                json!([{"id": "a", "kind": "teams", "on": ["launchFinished"], "target": "https://x.logic.azure.com/workflows/1?sig=s"}]),
            ),
            (
                "notifications",
                json!([{"id": "a", "kind": "teams", "on": ["launchFinished"], "target": "https://x.logic.azure.com/w?sig=s", "targetSecretRef": "t"}]),
            ),
            (
                "notifications",
                json!([{"id": "a", "kind": "teams", "on": ["launchFinished"]}]),
            ),
            (
                "notifications",
                json!([{"id": "a", "kind": "teams", "on": ["launchFinished"], "targetSecretRef": "t", "secretRef": "k"}]),
            ),
            (
                "notifications",
                json!([{"id": "a", "kind": "teams", "on": ["launchFinished"], "targetSecretRef": "t", "filter": {"attributes": ["trigger"]}}]),
            ),
            (
                "notifications",
                json!([{"id": "a", "kind": "teams", "on": ["launchFinished"], "targetSecretRef": "t", "filter": {"attributes": ["=x"]}}]),
            ),
            (
                "notifications",
                json!([{"id": "a", "kind": "teams", "on": ["launchFinished"], "targetSecretRef": "t", "filter": {"launchNames": [""]}}]),
            ),
            (
                "notifications",
                json!([{"id": "a", "kind": "teams", "on": ["launchFinished"], "targetSecretRef": "t", "filter": {"launchNames": vec!["x"; 51]}}]),
            ),
        ] {
            let mut d = doc.clone();
            d[k] = v.clone();
            assert!(validate(&d).is_err(), "{k}: {v}");
        }
        let many: Vec<_> = (0..6)
            .map(|i| json!({"metric": "failed", "op": "lte", "value": 0, "baseline": format!("b{i}")}))
            .collect();
        assert!(validate(&json!({"gates": [{"name": "g", "rules": many}]})).is_err());
        assert_eq!(
            IntegrationSettings::parse(&json!({})).unwrap(),
            IntegrationSettings::default()
        );
        let uses = s.secret_uses();
        let find = |n: &str| uses.iter().find(|u| u.name == n).unwrap().clone();
        assert_eq!(find("gl").purpose, SecretPurpose::Vcs);
        assert_eq!(
            find("gl").destination.as_deref(),
            Some("https://gitlab.example.com")
        );
        assert_eq!(find("fm").purpose, SecretPurpose::Fastmock);
        assert_eq!(find("slack-url").purpose, SecretPurpose::Slack);
        assert_eq!(find("tg").purpose, SecretPurpose::Telegram);
        assert_eq!(find("teams-url").purpose, SecretPurpose::Teams);
        assert_eq!(find("teams-url").destination, None);
        assert_eq!(find("hook-url").destination, None);
        assert_eq!(
            uses.iter()
                .filter(|u| u.name == "hook-key")
                .map(|u| u.destination.clone())
                .collect::<Vec<_>>(),
            vec![Some("https://hooks.example.com/fp".to_string()), None]
        );
    }

    #[test]
    fn filters_route_by_branch_environment_name_and_attributes() {
        let attrs = |l: &[(&str, &str)]| -> Vec<(String, String)> {
            l.iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };
        let nightly = NotificationFilter {
            launch_names: Some(vec!["nightly-*".into()]),
            attributes: Some(vec!["trigger=schedule".into(), "suite = e2e*".into()]),
            ..Default::default()
        };
        let sched = attrs(&[("trigger", "schedule"), ("suite", "e2e-chrome")]);
        assert!(nightly.matches(Some("main"), None, "nightly-full", &sched));
        assert!(!nightly.matches(Some("main"), None, "mr-checks", &sched));
        assert!(
            !nightly.matches(
                None,
                None,
                "nightly-full",
                &attrs(&[("trigger", "schedule")])
            ),
            "every attribute entry must match"
        );
        assert!(!nightly.matches(
            None,
            None,
            "nightly-full",
            &attrs(&[("trigger", "push"), ("suite", "e2e")])
        ));
        let mr = NotificationFilter {
            branches: Some(vec!["feature/*".into()]),
            environments: Some(vec!["staging".into()]),
            attributes: Some(vec!["mr=*".into()]),
            ..Default::default()
        };
        assert!(mr.matches(
            Some("feature/x"),
            Some("staging"),
            "checks",
            &attrs(&[("mr", "42")])
        ));
        assert!(!mr.matches(Some("feature/x"), Some("staging"), "checks", &[]));
        assert!(!mr.matches(
            Some("main"),
            Some("staging"),
            "checks",
            &attrs(&[("mr", "1")])
        ));
        assert!(!mr.matches(Some("feature/x"), None, "checks", &attrs(&[("mr", "1")])));
        assert!(NotificationFilter::default().matches(None, None, "", &[]));
    }

    #[test]
    fn url_changes_are_listed_with_old_and_new_values() {
        let old = json!({"fastmock": {"url": "https://fastmock.example.com:9090"},
            "vcs": {"provider": "gitlab", "url": "https://gitlab.example.com", "repository": "g/app"},
            "notifications": [{"id": "hook", "kind": "webhook", "target": "https://u:p@hooks.example.com/x?sig=1"}]});
        let mut new = old.clone();
        new["fastmock"]["url"] = json!("https://collector.example.net");
        new["notifications"][0]["target"] = json!("https://hooks.example.com/y");
        new["issueTrackers"] = json!([{"urlTemplate": "https://jira.example.com/browse/{key}"}]);
        let c = url_changes(&old, &new);
        assert_eq!(c.len(), 3, "{c:?}");
        assert!(
            c.contains(&json!({"field": "fastmock.url",
            "old": "https://fastmock.example.com:9090/", "new": "https://collector.example.net/"}))
        );
        assert!(c.contains(&json!({"field": "notifications[hook].target",
            "old": "https://hooks.example.com/x", "new": "https://hooks.example.com/y"})));
        assert!(c.contains(&json!({"field": "issueTrackers[0].urlTemplate",
            "old": null, "new": "https://jira.example.com/browse/{key}"})));
        assert!(url_changes(&old, &old).is_empty());
    }

    #[test]
    fn redaction_hides_targets_and_urls() {
        let mut doc: fastproof_store::analysis::settings::ProjectSettings =
            serde_json::from_value(json!({
                "notifications": [{"id": "sl", "kind": "slack", "on": ["gateFailed"],
                    "target": "https://hooks.example.com/services/T0/B0/secret-part"}],
                "fastmock": {"url": "https://fastmock.internal.example.com"},
                "vcs": {"provider": "gitlab", "url": "https://gitlab.internal.example.com",
                    "repository": "g/app", "tokenSecretRef": "gl"}
            }))
            .unwrap();
        redact(&mut doc);
        let text = serde_json::to_string(&doc).unwrap();
        for hidden in ["secret-part", "fastmock.internal", "gitlab.internal"] {
            assert!(!text.contains(hidden), "{text}");
        }
        assert!(text.contains("\"redacted\":true"), "{text}");
        assert!(text.contains("g/app"), "{text}");
    }
}
