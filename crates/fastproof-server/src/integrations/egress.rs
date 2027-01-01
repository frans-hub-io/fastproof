//! Outbound calls of integrations go through HTTP clients that only reach allowed hosts. Each
//! call names its [`CallSite`], which belongs to one [`Feature`] (one exhaustive match, so a
//! new outbound call cannot be added without a feature). A feature uses its own list,
//! `FASTPROOF_EGRESS_ALLOW_<FEATURE>`, when it is set, and `FASTPROOF_EGRESS_ALLOW` otherwise.
//! A list is a comma list of `host`, `*.domain`, `*`, IP addresses, each optionally with
//! `:port`; empty (or `none`) denies everything.
//!
//! DNS rebinding is handled by resolving in the client's own resolver: every address a name
//! resolves to is checked against the list of the call's feature, and the connection goes to
//! the checked addresses. Names that match only a wildcard must resolve to public addresses; a
//! host listed exactly (or an IP address listed exactly for the port of the URL) may be
//! internal. Redirects are checked hop by hop against the same list (credential headers are
//! dropped when the origin changes), a redirect to another host only reaches public
//! addresses, even when that host is listed exactly, and one from https to http is refused. Proxies from the environment are ignored,
//! and errors never carry the URL (which may hold a token) or the host (which may come from a
//! secret); denials are logged with the host for the operator.

use std::collections::BTreeMap;
use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::header::{CONTENT_LENGTH, CONTENT_TYPE, LOCATION, TRANSFER_ENCODING};
use reqwest::{Method, RequestBuilder, StatusCode};

/// Largest response body read from an integration endpoint.
pub const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;

/// The list used by features without their own.
pub const GLOBAL_LIST: &str = "FASTPROOF_EGRESS_ALLOW";

/// What an outbound call is for. Each feature may have its own allowlist.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Feature {
    /// Merge request comments and commit statuses.
    Vcs,
    /// Issue tracker APIs.
    Trackers,
    /// CI starts (reruns and test plan dispatches).
    Ci,
    /// Webhook, Slack, Teams, Telegram and email notifications.
    Notifications,
    /// Server-side imports from other systems.
    Imports,
    /// The FastMock request journal.
    FastMock,
}

impl Feature {
    pub const ALL: [Feature; 6] = [
        Feature::Vcs,
        Feature::Trackers,
        Feature::Ci,
        Feature::Notifications,
        Feature::Imports,
        Feature::FastMock,
    ];

    /// The variable of the feature's own list.
    pub const fn variable(self) -> &'static str {
        match self {
            Feature::Vcs => "FASTPROOF_EGRESS_ALLOW_VCS",
            Feature::Trackers => "FASTPROOF_EGRESS_ALLOW_TRACKERS",
            Feature::Ci => "FASTPROOF_EGRESS_ALLOW_CI",
            Feature::Notifications => "FASTPROOF_EGRESS_ALLOW_NOTIFICATIONS",
            Feature::Imports => "FASTPROOF_EGRESS_ALLOW_IMPORTS",
            Feature::FastMock => "FASTPROOF_EGRESS_ALLOW_FASTMOCK",
        }
    }
}

/// Every outbound call of the server. [`Egress::at`] takes one, and [`CallSite::feature`]
/// decides which list applies to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallSite {
    /// GitLab and GitHub API calls of `vcs` (comments, commit statuses).
    VcsApi,
    /// Issue tracker API calls (issues, comments, sync, requirement import).
    TrackerApi,
    /// Reruns and test plan dispatches (GitHub, GitLab, webhook).
    CiTrigger,
    /// Webhook, Slack and Telegram notifications.
    NotificationPost,
    /// Microsoft Teams workflow notifications.
    TeamsWorkflow,
    /// The SMTP relay of email notifications.
    SmtpRelay,
    /// The Allure TestOps case import.
    TestOpsImport,
    /// The FastMock request journal (correlation, mock interactions).
    FastMockJournal,
}

impl CallSite {
    pub const ALL: [CallSite; 8] = [
        CallSite::VcsApi,
        CallSite::TrackerApi,
        CallSite::CiTrigger,
        CallSite::NotificationPost,
        CallSite::TeamsWorkflow,
        CallSite::SmtpRelay,
        CallSite::TestOpsImport,
        CallSite::FastMockJournal,
    ];

    pub const fn feature(self) -> Feature {
        match self {
            CallSite::VcsApi => Feature::Vcs,
            CallSite::TrackerApi => Feature::Trackers,
            CallSite::CiTrigger => Feature::Ci,
            CallSite::NotificationPost | CallSite::TeamsWorkflow | CallSite::SmtpRelay => {
                Feature::Notifications
            }
            CallSite::TestOpsImport => Feature::Imports,
            CallSite::FastMockJournal => Feature::FastMock,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum HostPattern {
    Exact(String),
    Suffix(String),
    Any,
    Ip(IpAddr),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Rule {
    host: HostPattern,
    port: Option<u16>,
}

/// Why an outbound call was refused. The text names the list, never the host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EgressError {
    Scheme,
    NotAllowed {
        host: String,
        list: &'static str,
    },
    Internal {
        host: String,
        list: &'static str,
    },
    /// A name only a wildcard lists did not resolve.
    NoPublicAddress {
        host: String,
        list: &'static str,
    },
    /// A redirect to another host resolved to an internal address.
    RedirectInternal(String),
    /// The host of a redirect did not resolve.
    RedirectUnresolved(String),
    /// A redirect from https to http (the body and headers would go out in clear text).
    RedirectDowngrade(String),
    TooManyRedirects,
    /// An exactly listed host did not resolve.
    Resolve(String),
}

impl EgressError {
    /// What happened, for the server log: more exact than the text callers get.
    fn cause(&self) -> String {
        match self {
            EgressError::Internal { .. } | EgressError::RedirectInternal(_) => {
                "the host has an internal address".into()
            }
            EgressError::NoPublicAddress { .. } | EgressError::RedirectUnresolved(_) => {
                "the host does not resolve".into()
            }
            e => e.to_string(),
        }
    }

    /// The refused host, for the server log.
    pub fn host(&self) -> &str {
        match self {
            EgressError::NotAllowed { host, .. }
            | EgressError::Internal { host, .. }
            | EgressError::NoPublicAddress { host, .. }
            | EgressError::RedirectInternal(host)
            | EgressError::RedirectUnresolved(host)
            | EgressError::RedirectDowngrade(host)
            | EgressError::Resolve(host) => host,
            EgressError::Scheme | EgressError::TooManyRedirects => "",
        }
    }
}

impl fmt::Display for EgressError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EgressError::Scheme => f.write_str("egress denied: only http and https URLs"),
            EgressError::NotAllowed { list, .. } => {
                write!(f, "egress denied: the host is not in {list}")
            }
            // One text for both: a name only a wildcard lists does not tell whether it exists inside.
            EgressError::Internal { list, .. } | EgressError::NoPublicAddress { list, .. } => write!(
                f,
                "egress denied: the host does not resolve or has an internal address (list it exactly in {list} to allow it)"
            ),
            EgressError::RedirectInternal(_) | EgressError::RedirectUnresolved(_) => f.write_str(
                "egress denied: a redirect leads to another host that does not resolve or has an internal address",
            ),
            EgressError::RedirectDowngrade(_) => {
                f.write_str("egress denied: a redirect from https to http is not followed")
            }
            EgressError::TooManyRedirects => f.write_str("egress denied: too many redirects"),
            EgressError::Resolve(_) => f.write_str("cannot resolve the host"),
        }
    }
}

impl std::error::Error for EgressError {}

/// One parsed allowlist.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EgressPolicy {
    rules: Vec<Rule>,
    list: &'static str,
}

impl Default for EgressPolicy {
    fn default() -> Self {
        Self {
            rules: Vec::new(),
            list: GLOBAL_LIST,
        }
    }
}

/// Loopback, private, link-local, shared, multicast, unspecified and reserved addresses,
/// including IPv4 addresses embedded in IPv6.
pub fn is_internal(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => internal_v4(v),
        IpAddr::V6(v) => internal_v6(v),
    }
}

fn internal_v4(v: Ipv4Addr) -> bool {
    let o = v.octets();
    v.is_loopback()
        || v.is_private()
        || v.is_link_local()
        || v.is_unspecified()
        || v.is_broadcast()
        || v.is_multicast()
        || o[0] == 0
        || (o[0] == 100 && (64..=127).contains(&o[1]))
        || (o[0] == 192 && o[1] == 0 && o[2] == 0)
        || (o[0] == 198 && (18..=19).contains(&o[1]))
        || o[0] >= 240
}

fn internal_v6(v: Ipv6Addr) -> bool {
    if let Some(m) = v.to_ipv4_mapped() {
        return internal_v4(m);
    }
    let s = v.segments();
    if s[0] == 0x64 && s[1] == 0xff9b {
        let e = Ipv4Addr::new((s[6] >> 8) as u8, s[6] as u8, (s[7] >> 8) as u8, s[7] as u8);
        return internal_v4(e);
    }
    if s[0] == 0x2002 {
        let e = Ipv4Addr::new((s[1] >> 8) as u8, s[1] as u8, (s[2] >> 8) as u8, s[2] as u8);
        return internal_v4(e);
    }
    v.is_loopback()
        || v.is_unspecified()
        || v.is_multicast()
        || (s[0] & 0xfe00) == 0xfc00
        || (s[0] & 0xffc0) == 0xfe80
        || (s[0] & 0xffc0) == 0xfec0
        || s[..6] == [0, 0, 0, 0, 0, 0]
}

fn split_port(s: &str) -> Result<(&str, Option<u16>), String> {
    if let Some(rest) = s.strip_prefix('[') {
        let (h, tail) = rest
            .split_once(']')
            .ok_or_else(|| format!("{s:?}: unclosed ["))?;
        return match tail.strip_prefix(':') {
            Some(p) => Ok((h, Some(p.parse().map_err(|_| format!("{s:?}: bad port"))?))),
            None if tail.is_empty() => Ok((h, None)),
            None => Err(format!("{s:?}: unexpected text after ]")),
        };
    }
    if s.matches(':').count() == 1 {
        let (h, p) = s.split_once(':').unwrap_or((s, ""));
        return Ok((h, Some(p.parse().map_err(|_| format!("{s:?}: bad port"))?)));
    }
    Ok((s, None))
}

fn url_host(u: &url::Url) -> Option<String> {
    match u.host()? {
        url::Host::Domain(d) => Some(d.trim_end_matches('.').to_ascii_lowercase()),
        url::Host::Ipv4(v) => Some(v.to_string()),
        url::Host::Ipv6(v) => Some(v.to_string()),
    }
}

impl EgressPolicy {
    /// Parses `FASTPROOF_EGRESS_ALLOW`.
    pub fn parse(s: &str) -> Result<Self, String> {
        Self::parse_list(GLOBAL_LIST, s)
    }

    /// Parses the list named `list` (used in error texts). `none` is an empty list.
    pub fn parse_list(list: &'static str, s: &str) -> Result<Self, String> {
        let mut rules = Vec::new();
        if s.trim().eq_ignore_ascii_case("none") {
            return Ok(Self { rules, list });
        }
        for raw in s.split(',') {
            let item = raw.trim().to_ascii_lowercase();
            if item.is_empty() {
                continue;
            }
            let (h, port) = split_port(&item)?;
            let host = if h == "*" {
                HostPattern::Any
            } else if let Ok(ip) = h.parse::<IpAddr>() {
                HostPattern::Ip(ip)
            } else if let Some(suffix) = h.strip_prefix("*.") {
                if suffix.is_empty() || suffix.contains('*') {
                    return Err(format!("{item:?}: only a leading *. is supported"));
                }
                HostPattern::Suffix(suffix.trim_end_matches('.').to_string())
            } else {
                if h.contains('*')
                    || h.contains('/')
                    || !h
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_'))
                {
                    return Err(format!("{item:?}: not a host name"));
                }
                HostPattern::Exact(h.trim_end_matches('.').to_string())
            };
            rules.push(Rule { host, port });
        }
        if rules.len() > 500 {
            return Err("at most 500 entries".into());
        }
        Ok(Self { rules, list })
    }

    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    /// The variable this list comes from.
    pub fn list(&self) -> &'static str {
        self.list
    }

    fn not_allowed(&self, host: &str) -> EgressError {
        EgressError::NotAllowed {
            host: host.to_string(),
            list: self.list,
        }
    }

    fn internal(&self, host: &str) -> EgressError {
        EgressError::Internal {
            host: host.to_string(),
            list: self.list,
        }
    }

    /// `Some(true)` when the rule lists the host exactly, `Some(false)` when it matches by a
    /// wildcard, `None` when it does not match (ports are not compared here).
    fn host_match(r: &Rule, h: &str, ip: Option<IpAddr>) -> Option<bool> {
        match (&r.host, ip) {
            (HostPattern::Ip(a), Some(b)) => (*a == b).then_some(true),
            (HostPattern::Ip(_), None) => None,
            (HostPattern::Exact(e), None) => (e == h).then_some(true),
            (HostPattern::Suffix(s), None) => (h.len() > s.len()
                && h.ends_with(s.as_str())
                && h.as_bytes()[h.len() - s.len() - 1] == b'.')
                .then_some(false),
            (HostPattern::Any, _) => Some(false),
            (_, Some(_)) => None,
        }
    }

    fn normalize(host: &str) -> (String, Option<IpAddr>) {
        let h = host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .trim_end_matches('.')
            .to_ascii_lowercase();
        let ip = h.parse::<IpAddr>().ok();
        (h, ip)
    }

    /// Whether `host` (a name or an IP address) may be called on `port`: `Some(true)` when a
    /// rule lists it exactly for that port (internal addresses allowed), `Some(false)` when
    /// only a wildcard matches, `None` when it is not allowed.
    pub fn allows(&self, host: &str, port: u16) -> Option<bool> {
        let (h, ip) = Self::normalize(host);
        let mut found = None;
        for r in &self.rules {
            if r.port.is_some_and(|rp| rp != port) {
                continue;
            }
            match Self::host_match(r, &h, ip) {
                Some(true) => return Some(true),
                Some(false) => found = Some(false),
                None => {}
            }
        }
        found
    }

    /// Whether a rule (on any port) matches the name; with `exact_only`, only exact rules.
    /// For the resolvers, which do not see the port: the port was checked with the URL.
    fn names(&self, host: &str, exact_only: bool) -> bool {
        let (h, ip) = Self::normalize(host);
        self.rules
            .iter()
            .filter_map(|r| Self::host_match(r, &h, ip))
            .any(|exact| exact || !exact_only)
    }

    /// Checks a URL before a request: scheme, host and port, and the address of an IP host.
    /// Returns whether the host is listed exactly for that port (its names may then resolve to
    /// internal addresses).
    pub fn check_url(&self, u: &url::Url) -> Result<bool, EgressError> {
        if !matches!(u.scheme(), "http" | "https") {
            return Err(EgressError::Scheme);
        }
        let host = url_host(u).ok_or_else(|| self.not_allowed("(no host)"))?;
        let port = u
            .port_or_known_default()
            .ok_or_else(|| self.not_allowed(&host))?;
        let explicit = self
            .allows(&host, port)
            .ok_or_else(|| self.not_allowed(&host))?;
        if let Ok(ip) = host.parse::<IpAddr>()
            && !explicit
            && is_internal(ip)
        {
            return Err(self.internal(&host));
        }
        Ok(explicit)
    }

    /// Resolves an allowed host for a connection to `port` and returns only addresses it may
    /// connect to.
    pub async fn resolve(&self, host: &str, port: u16) -> Result<Vec<SocketAddr>, EgressError> {
        let explicit = self
            .allows(host, port)
            .ok_or_else(|| self.not_allowed(host))?;
        lookup(self, host, port, explicit).await
    }
}

async fn lookup(
    policy: &EgressPolicy,
    host: &str,
    port: u16,
    allow_internal: bool,
) -> Result<Vec<SocketAddr>, EgressError> {
    let addrs: Vec<SocketAddr> = match host.parse::<IpAddr>() {
        Ok(ip) => vec![SocketAddr::new(ip, port)],
        Err(_) => tokio::net::lookup_host((host, port))
            .await
            .map(Iterator::collect)
            .unwrap_or_default(),
    };
    if addrs.is_empty() {
        return Err(if allow_internal {
            EgressError::Resolve(host.to_string())
        } else {
            EgressError::NoPublicAddress {
                host: host.to_string(),
                list: policy.list,
            }
        });
    }
    if !allow_internal && addrs.iter().any(|a| is_internal(a.ip())) {
        return Err(policy.internal(host));
    }
    Ok(addrs)
}

/// The global list and the lists of features that have their own.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EgressConfig {
    pub global: Arc<EgressPolicy>,
    pub features: BTreeMap<Feature, Arc<EgressPolicy>>,
}

impl EgressConfig {
    /// Only the global list.
    pub fn global(policy: EgressPolicy) -> Self {
        Self {
            global: Arc::new(policy),
            features: BTreeMap::new(),
        }
    }

    /// Reads `FASTPROOF_EGRESS_ALLOW` and `FASTPROOF_EGRESS_ALLOW_<FEATURE>` with `var`
    /// (which returns `None` for unset or blank variables).
    pub fn from_vars(var: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let global = EgressPolicy::parse(&var(GLOBAL_LIST).unwrap_or_default())
            .map_err(|e| format!("{GLOBAL_LIST}: {e}"))?;
        let mut features = BTreeMap::new();
        for f in Feature::ALL {
            if let Some(v) = var(f.variable()) {
                let p = EgressPolicy::parse_list(f.variable(), &v)
                    .map_err(|e| format!("{}: {e}", f.variable()))?;
                features.insert(f, Arc::new(p));
            }
        }
        Ok(Self {
            global: Arc::new(global),
            features,
        })
    }

    /// The list that applies to `feature`.
    pub fn policy(&self, feature: Feature) -> &Arc<EgressPolicy> {
        self.features.get(&feature).unwrap_or(&self.global)
    }

    pub fn is_empty(&self) -> bool {
        self.global.is_empty() && self.features.values().all(|p| p.is_empty())
    }
}

/// The resolver of one of the two clients of a list. reqwest hands a resolver the name without
/// the port, so the decision that needs the port (exact listing or wildcard) is made per
/// request from the URL, and the request goes to the client of that decision: the public
/// client never connects to internal addresses, the explicit one is used only for hosts listed
/// exactly for the URL's port.
struct PolicyResolver {
    policy: Arc<EgressPolicy>,
    explicit: bool,
}

impl Resolve for PolicyResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let policy = self.policy.clone();
        let explicit = self.explicit;
        let host = name.as_str().to_string();
        Box::pin(async move {
            if !policy.names(&host, explicit) {
                return Err(policy.not_allowed(&host).into());
            }
            let addrs = lookup(&policy, &host, 0, explicit).await?;
            let it: Addrs = Box::new(addrs.into_iter());
            Ok(it)
        })
    }
}

/// An outbound call that failed.
#[derive(Debug)]
pub enum OutboundError {
    /// Refused by the egress policy (not retried).
    Denied(EgressError),
    /// Network or protocol error (retried); the text has no URL.
    Network(String),
    /// The response was larger than allowed.
    TooLarge,
}

impl fmt::Display for OutboundError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OutboundError::Denied(e) => e.fmt(f),
            OutboundError::Network(e) => write!(f, "request failed: {e}"),
            OutboundError::TooLarge => f.write_str("response too large"),
        }
    }
}

impl std::error::Error for OutboundError {}

fn classify(e: reqwest::Error) -> OutboundError {
    let mut src: Option<&(dyn std::error::Error + 'static)> = Some(&e);
    while let Some(s) = src {
        if let Some(d) = s.downcast_ref::<EgressError>() {
            return OutboundError::Denied(d.clone());
        }
        src = s.source();
    }
    let kind = if e.is_timeout() {
        "timed out"
    } else if e.is_connect() {
        "connection failed"
    } else if e.is_redirect() {
        "too many redirects"
    } else if e.is_body() || e.is_decode() {
        "reading the response failed"
    } else {
        "error"
    };
    let detail = e.without_url().to_string();
    OutboundError::Network(format!("{kind} ({detail})"))
}

/// A response read in full (bounded).
#[derive(Debug)]
pub struct OutResponse {
    pub status: u16,
    pub headers: reqwest::header::HeaderMap,
    pub body: Bytes,
}

impl OutResponse {
    pub fn json<T: serde::de::DeserializeOwned>(&self) -> Result<T, OutboundError> {
        serde_json::from_slice(&self.body)
            .map_err(|_| OutboundError::Network("the response is not the expected JSON".into()))
    }
}

/// Redirects followed by [`Outbound::send`].
pub const MAX_REDIRECTS: usize = 3;

/// Headers dropped when a redirect leaves the origin of the request.
const CREDENTIAL_HEADERS: [&str; 6] = [
    "authorization",
    "proxy-authorization",
    "cookie",
    "private-token",
    "job-token",
    "x-api-key",
];

/// The two clients of one list (see [`PolicyResolver`]).
#[derive(Clone)]
struct Channel {
    policy: Arc<EgressPolicy>,
    public: reqwest::Client,
    explicit: reqwest::Client,
}

impl Channel {
    fn new(policy: Arc<EgressPolicy>) -> anyhow::Result<Self> {
        Ok(Self {
            public: client(&policy, false)?,
            explicit: client(&policy, true)?,
            policy,
        })
    }
}

fn client(policy: &Arc<EgressPolicy>, explicit: bool) -> anyhow::Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .user_agent(format!("FastProof/{}", crate::VERSION))
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .dns_resolver(Arc::new(PolicyResolver {
            policy: policy.clone(),
            explicit,
        }))
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(20))
        .build()?)
}

/// Where a redirect from `from` to `location` goes. A redirect from https to http is refused:
/// the body and the headers that stay (a webhook signature, say) would go out in clear text.
fn redirect_url(from: &url::Url, location: &str) -> Result<url::Url, OutboundError> {
    let to = from
        .join(location)
        .map_err(|_| OutboundError::Network("the redirect location is not a URL".into()))?;
    if from.scheme() == "https" && to.scheme() == "http" {
        return Err(OutboundError::Denied(EgressError::RedirectDowngrade(
            url_host(&to).unwrap_or_default(),
        )));
    }
    Ok(to)
}

/// The request for the next hop of a redirect.
fn redirected(mut req: reqwest::Request, status: StatusCode, to: url::Url) -> reqwest::Request {
    let method = req.method().clone();
    let to_get = (status == StatusCode::SEE_OTHER && method != Method::HEAD)
        || (matches!(status, StatusCode::MOVED_PERMANENTLY | StatusCode::FOUND)
            && method == Method::POST);
    let h = req.headers_mut();
    if to_get {
        for name in [CONTENT_TYPE, CONTENT_LENGTH, TRANSFER_ENCODING] {
            h.remove(name);
        }
    }
    if req.url().origin() != to.origin() {
        for name in CREDENTIAL_HEADERS {
            req.headers_mut().remove(name);
        }
    }
    if to_get {
        *req.method_mut() = Method::GET;
        *req.body_mut() = None;
    }
    *req.url_mut() = to;
    req
}

/// The egress-checked HTTP clients: one pair for the global list and one for each feature with
/// its own list. Calls go through [`Egress::at`], which needs the [`CallSite`].
#[derive(Clone)]
pub struct Egress {
    global: Channel,
    features: BTreeMap<Feature, Channel>,
}

impl fmt::Debug for Egress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Egress")
            .field("global", &self.global.policy)
            .field("features", &self.features.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

impl Egress {
    pub fn new(cfg: &EgressConfig) -> anyhow::Result<Self> {
        fastproof_blob::install_crypto_provider();
        let mut features = BTreeMap::new();
        for (f, p) in &cfg.features {
            features.insert(*f, Channel::new(p.clone())?);
        }
        Ok(Self {
            global: Channel::new(cfg.global.clone())?,
            features,
        })
    }

    /// The client of an outbound call.
    pub fn at(&self, site: CallSite) -> Outbound<'_> {
        Outbound {
            ch: self.features.get(&site.feature()).unwrap_or(&self.global),
            site,
        }
    }
}

/// The client of one call site. It never follows redirects by itself: [`Outbound::send`]
/// follows them hop by hop, checking every URL against the site's list and dropping credential
/// headers when the origin changes, and [`Outbound::send_no_redirect`] does not follow them.
#[derive(Clone, Copy)]
pub struct Outbound<'a> {
    ch: &'a Channel,
    site: CallSite,
}

impl<'a> Outbound<'a> {
    /// The variable of the list that applies.
    pub fn list(&self) -> &'static str {
        self.ch.policy.list()
    }

    fn denied(&self, e: EgressError) -> OutboundError {
        tracing::warn!(site = ?self.site, list = self.ch.policy.list(), host = e.host(), reason = %e.cause(), "egress denied");
        OutboundError::Denied(e)
    }

    fn classify(&self, e: reqwest::Error) -> OutboundError {
        match classify(e) {
            OutboundError::Denied(d) => self.denied(d),
            other => other,
        }
    }

    /// Checks a URL against the list without calling it.
    pub fn check_url(&self, u: &url::Url) -> Result<(), OutboundError> {
        self.ch
            .policy
            .check_url(u)
            .map(|_| ())
            .map_err(|e| self.denied(e))
    }

    /// The addresses `host` may be reached at on `port` (for clients other than HTTP).
    pub async fn resolve(&self, host: &str, port: u16) -> Result<Vec<SocketAddr>, OutboundError> {
        self.ch
            .policy
            .resolve(host, port)
            .await
            .map_err(|e| self.denied(e))
    }

    /// A request to `url` after checking it against the list.
    pub fn request(&self, method: Method, url: &str) -> Result<RequestBuilder, OutboundError> {
        let u = url::Url::parse(url).map_err(|_| OutboundError::Network("invalid URL".into()))?;
        self.ch.policy.check_url(&u).map_err(|e| self.denied(e))?;
        Ok(self.ch.public.request(method, u))
    }

    /// Sends, following up to [`MAX_REDIRECTS`] redirects, and reads the response body up to
    /// `max` bytes.
    pub async fn send(&self, rb: RequestBuilder, max: usize) -> Result<OutResponse, OutboundError> {
        self.send_with(rb, max, true).await
    }

    /// Sends without following redirects (a 3xx answer is returned as it is), for requests
    /// that carry credentials.
    pub async fn send_no_redirect(
        &self,
        rb: RequestBuilder,
        max: usize,
    ) -> Result<OutResponse, OutboundError> {
        self.send_with(rb, max, false).await
    }

    async fn send_with(
        &self,
        rb: RequestBuilder,
        max: usize,
        follow: bool,
    ) -> Result<OutResponse, OutboundError> {
        let mut req = rb.build().map_err(|e| self.classify(e))?;
        let first = url_host(req.url());
        let mut hops = 0;
        let mut resp = loop {
            let mut explicit = self
                .ch
                .policy
                .check_url(req.url())
                .map_err(|e| self.denied(e))?;
            let host = url_host(req.url());
            let moved = explicit && hops > 0 && host != first;
            if moved {
                if let Some(h) = host.as_deref()
                    && h.parse::<IpAddr>().is_ok_and(is_internal)
                {
                    return Err(self.denied(EgressError::RedirectInternal(h.to_string())));
                }
                explicit = false;
            }
            let http = if explicit {
                &self.ch.explicit
            } else {
                &self.ch.public
            };
            let again = if follow { req.try_clone() } else { None };
            let resp = http.execute(req).await.map_err(|e| match classify(e) {
                OutboundError::Denied(EgressError::Internal { host, .. }) if moved => {
                    self.denied(EgressError::RedirectInternal(host))
                }
                OutboundError::Denied(EgressError::NoPublicAddress { host, .. }) if moved => {
                    self.denied(EgressError::RedirectUnresolved(host))
                }
                OutboundError::Denied(d) => self.denied(d),
                other => other,
            })?;
            let location = resp
                .headers()
                .get(LOCATION)
                .and_then(|l| l.to_str().ok())
                .map(str::to_string);
            match (again, location) {
                (Some(next), Some(loc)) if resp.status().is_redirection() => {
                    if hops >= MAX_REDIRECTS {
                        return Err(self.denied(EgressError::TooManyRedirects));
                    }
                    let to = redirect_url(next.url(), &loc).map_err(|e| match e {
                        OutboundError::Denied(d) => self.denied(d),
                        other => other,
                    })?;
                    req = redirected(next, resp.status(), to);
                    hops += 1;
                }
                _ => break resp,
            }
        };
        let status = resp.status().as_u16();
        let headers = resp.headers().clone();
        let mut body = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|e| self.classify(e))? {
            if body.len() + chunk.len() > max {
                return Err(OutboundError::TooLarge);
            }
            body.extend_from_slice(&chunk);
        }
        Ok(OutResponse {
            status,
            headers,
            body: Bytes::from(body),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(list: &str) -> Egress {
        Egress::new(&EgressConfig::global(EgressPolicy::parse(list).unwrap())).unwrap()
    }

    /// A target answers a redirect to a deeply nested `blob:` URL. Comparing origins recursed
    /// once per level in url < 2.5.9 (RUSTSEC-2026-0592) and aborted the whole process on a
    /// runtime thread's 2 MiB stack.
    #[test]
    fn a_nested_blob_redirect_does_not_overflow_the_stack() {
        let to = format!("{}http://example.com/", "blob:".repeat(20_000));
        let h = std::thread::Builder::new()
            .stack_size(2 << 20)
            .spawn(move || {
                let from: url::Url = "https://hooks.example.com/x".parse().unwrap();
                let to = from.join(&to).unwrap();
                let req = reqwest::Request::new(Method::POST, from);
                let next = redirected(req, StatusCode::FOUND, to);
                next.url().scheme().to_string()
            })
            .unwrap();
        assert_eq!(h.join().unwrap(), "blob");
    }

    /// Review regression: a redirect from https to http is not followed, and the refusal
    /// names no host.
    #[test]
    fn a_redirect_from_https_to_http_is_refused() {
        let from: url::Url = "https://hooks.example.com/x".parse().unwrap();
        let err = redirect_url(&from, "http://other.example.net/y").unwrap_err();
        assert!(
            matches!(&err, OutboundError::Denied(EgressError::RedirectDowngrade(h)) if h == "other.example.net"),
            "{err}"
        );
        assert!(!err.to_string().contains("example"), "{err}");
        let err = redirect_url(&from, "http://hooks.example.com/y").unwrap_err();
        assert!(matches!(
            err,
            OutboundError::Denied(EgressError::RedirectDowngrade(_))
        ));
        for ok in ["/y", "https://other.example.net/y"] {
            assert_eq!(redirect_url(&from, ok).unwrap().scheme(), "https", "{ok}");
        }
        let plain: url::Url = "http://hooks.example.com/x".parse().unwrap();
        assert_eq!(
            redirect_url(&plain, "https://hooks.example.com/y")
                .unwrap()
                .scheme(),
            "https"
        );
        assert_eq!(redirect_url(&plain, "/y").unwrap().scheme(), "http");
    }

    #[test]
    fn classifies_internal_addresses() {
        for a in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "::1",
            "::",
            "fd00::1",
            "fe80::1",
            "::ffff:10.0.0.1",
            "64:ff9b::a00:1",
            "2002:a00:1::",
            "::127.0.0.1",
            "224.0.0.1",
        ] {
            assert!(is_internal(a.parse().unwrap()), "{a}");
        }
        for a in [
            "198.51.100.7",
            "203.0.113.9",
            "8.8.8.8",
            "2001:db8::1",
            "::ffff:198.51.100.1",
        ] {
            assert!(!is_internal(a.parse().unwrap()), "{a}");
        }
    }

    #[test]
    fn allowlist_matching() {
        let p = EgressPolicy::parse(
            "hooks.example.com, *.example.org, 127.0.0.1:8080, gitlab.example.net:443",
        )
        .unwrap();
        assert_eq!(p.allows("hooks.example.com", 443), Some(true));
        assert_eq!(p.allows("HOOKS.example.com.", 8443), Some(true));
        assert_eq!(p.allows("a.example.org", 443), Some(false));
        assert_eq!(p.allows("example.org", 443), None);
        assert_eq!(p.allows("evil-example.org", 443), None);
        assert_eq!(p.allows("127.0.0.1", 8080), Some(true));
        assert_eq!(p.allows("127.0.0.1", 8081), None);
        assert_eq!(p.allows("gitlab.example.net", 80), None);
        assert_eq!(p.allows("other.example.com", 443), None);
        assert!(EgressPolicy::parse("").unwrap().is_empty());
        assert_eq!(
            EgressPolicy::parse("").unwrap().allows("example.com", 443),
            None
        );
        assert!(EgressPolicy::parse("a*b.example.com").is_err());
        assert!(EgressPolicy::parse("host:notaport").is_err());
        let any = EgressPolicy::parse("*").unwrap();
        assert_eq!(any.allows("example.com", 443), Some(false));
        let u = |s: &str| url::Url::parse(s).unwrap();
        assert_eq!(any.check_url(&u("https://198.51.100.4/x")), Ok(false));
        assert_eq!(
            any.check_url(&u("http://10.0.0.1/")),
            Err(EgressError::Internal {
                host: "10.0.0.1".into(),
                list: GLOBAL_LIST
            })
        );
        assert_eq!(
            any.check_url(&u("http://[::ffff:127.0.0.1]/")),
            Err(EgressError::Internal {
                host: "::ffff:127.0.0.1".into(),
                list: GLOBAL_LIST
            })
        );
        assert_eq!(
            any.check_url(&u("ftp://example.com/")),
            Err(EgressError::Scheme)
        );
        assert_eq!(p.check_url(&u("http://127.0.0.1:8080/hook")), Ok(true));
        let mixed = EgressPolicy::parse("gitlab.example.net:443, *").unwrap();
        assert_eq!(mixed.check_url(&u("https://gitlab.example.net/")), Ok(true));
        assert_eq!(
            mixed.check_url(&u("http://gitlab.example.net:22/")),
            Ok(false),
            "another port of an exactly listed host is only a wildcard match"
        );
    }

    #[tokio::test]
    async fn wildcard_names_must_resolve_publicly() {
        let p = EgressPolicy::parse("*.localhost, localhost").unwrap();
        assert!(p.resolve("localhost", 80).await.is_ok());
        assert!(matches!(
            p.resolve("foo.localhost", 80).await,
            Err(EgressError::Internal { .. }) | Err(EgressError::NoPublicAddress { .. })
        ));
        assert!(matches!(
            p.resolve("example.com", 80).await,
            Err(EgressError::NotAllowed { .. })
        ));
        let ported = EgressPolicy::parse("localhost:8080, *").unwrap();
        assert!(ported.resolve("localhost", 8080).await.is_ok());
        assert!(matches!(
            ported.resolve("localhost", 22).await,
            Err(EgressError::Internal { .. })
        ));
    }

    #[tokio::test]
    async fn a_wildcard_does_not_tell_which_names_exist_inside() {
        let p = EgressPolicy::parse("*, missing.invalid").unwrap();
        let text = |r: Result<Vec<SocketAddr>, EgressError>| r.unwrap_err().to_string();
        let inside = text(p.resolve("localhost", 80).await);
        let missing = text(p.resolve("other.invalid", 80).await);
        assert_eq!(inside, missing);
        assert!(inside.contains(GLOBAL_LIST), "{inside}");
        assert_eq!(
            text(p.resolve("missing.invalid", 80).await),
            "cannot resolve the host",
            "an exactly listed name is no secret"
        );
        let moved = EgressError::RedirectInternal("a".into());
        let gone = EgressError::RedirectUnresolved("a".into());
        assert_eq!(moved.to_string(), gone.to_string());
        assert_ne!(moved.cause(), gone.cause());
    }

    type Seen = Arc<std::sync::Mutex<Vec<String>>>;

    /// A listener answering every connection with `answer`, keeping the request heads.
    async fn listener(answer: String) -> (u16, Seen) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let seen: Seen = Arc::default();
        let s = seen.clone();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = l.accept().await {
                let mut buf = vec![0u8; 8192];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                s.lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase());
                let _ = sock.write_all(answer.as_bytes()).await;
            }
        });
        (port, seen)
    }

    const NO_CONTENT: &str =
        "HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";

    #[tokio::test]
    async fn the_port_survives_name_resolution() {
        let (port, seen) = listener(NO_CONTENT.into()).await;
        let other = if port == 1 { 2 } else { 1 };
        let e = one(&format!("localhost:{other}, *"));
        let e = e.at(CallSite::NotificationPost);
        let rb = e
            .request(Method::GET, &format!("http://localhost:{port}/"))
            .unwrap();
        let err = e.send(rb, 1024).await.unwrap_err();
        assert!(
            matches!(err, OutboundError::Denied(EgressError::Internal { .. })),
            "localhost:{other} must not open localhost:{port}: {err}"
        );
        assert!(seen.lock().unwrap().is_empty());
        let ok = one(&format!("localhost:{port}, *"));
        let ok = ok.at(CallSite::NotificationPost);
        let rb = ok
            .request(Method::GET, &format!("http://localhost:{port}/"))
            .unwrap();
        assert_eq!(ok.send(rb, 1024).await.unwrap().status, 204);
    }

    #[tokio::test]
    async fn redirects_drop_credentials_across_origins() {
        let (to, landed) = listener(NO_CONTENT.into()).await;
        let (from, _) = listener(format!(
            "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{to}/landed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        ))
        .await;
        let e = one("127.0.0.1");
        let e = e.at(CallSite::NotificationPost);
        let url = format!("http://127.0.0.1:{from}/start");
        let with_token = || {
            e.request(Method::POST, &url)
                .unwrap()
                .header("PRIVATE-TOKEN", "glpat-secret")
                .bearer_auth("also-secret")
                .body("{}")
        };
        let r = e.send_no_redirect(with_token(), 1024).await.unwrap();
        assert_eq!(r.status, 302);
        assert!(landed.lock().unwrap().is_empty());
        let r = e.send(with_token(), 1024).await.unwrap();
        assert_eq!(r.status, 204);
        let heads = landed.lock().unwrap().clone();
        assert_eq!(heads.len(), 1);
        assert!(heads[0].starts_with("get /landed"), "{}", heads[0]);
        for secret in [
            "private-token",
            "authorization",
            "glpat-secret",
            "also-secret",
        ] {
            assert!(!heads[0].contains(secret), "{secret} leaked: {}", heads[0]);
        }
        let same = redirected(
            with_token().build().unwrap(),
            StatusCode::TEMPORARY_REDIRECT,
            url::Url::parse(&format!("http://127.0.0.1:{from}/again")).unwrap(),
        );
        assert_eq!(same.method(), Method::POST);
        assert!(
            same.headers().contains_key("private-token"),
            "same origin keeps them"
        );
    }

    #[tokio::test]
    async fn errors_never_carry_the_url() {
        let e = one("127.0.0.1");
        let e = e.at(CallSite::NotificationPost);
        let rb = e
            .request(
                Method::POST,
                "http://127.0.0.1:1/botSECRET-TOKEN-123/sendMessage",
            )
            .unwrap();
        let err = e.send(rb, 1024).await.unwrap_err();
        let text = format!("{err} {err:?}");
        assert!(matches!(err, OutboundError::Network(_)), "{text}");
        assert!(!text.contains("SECRET-TOKEN-123"), "{text}");
        let denied = e.request(Method::GET, "http://hooks.example.com/botSECRET-TOKEN-123");
        assert!(!format!("{:?}", denied.unwrap_err()).contains("SECRET"));
    }

    fn vars(pairs: &[(&str, String)]) -> EgressConfig {
        let m: BTreeMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect();
        EgressConfig::from_vars(|k| m.get(k).filter(|v| !v.trim().is_empty()).cloned()).unwrap()
    }

    fn site_of(f: Feature) -> CallSite {
        CallSite::ALL
            .into_iter()
            .find(|s| s.feature() == f)
            .unwrap()
    }

    #[test]
    fn every_feature_has_a_call_site_and_a_variable() {
        for f in Feature::ALL {
            assert_eq!(site_of(f).feature(), f);
            assert!(f.variable().starts_with("FASTPROOF_EGRESS_ALLOW_"));
        }
        let c = vars(&[
            ("FASTPROOF_EGRESS_ALLOW", "*".into()),
            ("FASTPROOF_EGRESS_ALLOW_IMPORTS", "none".into()),
        ]);
        assert!(c.policy(Feature::Imports).is_empty());
        assert_eq!(
            c.policy(Feature::Imports).list(),
            "FASTPROOF_EGRESS_ALLOW_IMPORTS"
        );
        assert_eq!(c.policy(Feature::Vcs).list(), GLOBAL_LIST);
        let bad = EgressConfig::from_vars(|k| {
            (k == "FASTPROOF_EGRESS_ALLOW_CI").then(|| "a*b.example.com".to_string())
        })
        .unwrap_err();
        assert!(bad.starts_with("FASTPROOF_EGRESS_ALLOW_CI:"), "{bad}");
    }

    /// A host listed only for VCS is refused for every other feature, before any connection,
    /// and the error names the feature's list but not the host.
    #[tokio::test]
    async fn a_host_listed_for_one_feature_is_refused_for_the_others() {
        let (port, seen) = listener(NO_CONTENT.into()).await;
        let e = Egress::new(&vars(&[
            ("FASTPROOF_EGRESS_ALLOW", "*.example.org".into()),
            ("FASTPROOF_EGRESS_ALLOW_VCS", format!("localhost:{port}")),
        ]))
        .unwrap();
        let url = format!("http://localhost:{port}/api/v4/projects");
        let vcs = e.at(CallSite::VcsApi);
        let rb = vcs.request(Method::GET, &url).unwrap();
        assert_eq!(vcs.send_no_redirect(rb, 1024).await.unwrap().status, 204);
        assert_eq!(seen.lock().unwrap().len(), 1);
        for site in CallSite::ALL
            .into_iter()
            .filter(|s| s.feature() != Feature::Vcs)
        {
            let out = e.at(site);
            let err = out.request(Method::POST, &url).unwrap_err();
            let text = err.to_string();
            assert!(
                matches!(err, OutboundError::Denied(EgressError::NotAllowed { .. })),
                "{site:?}: {text}"
            );
            assert_eq!(
                text,
                "egress denied: the host is not in FASTPROOF_EGRESS_ALLOW"
            );
            assert!(!text.contains("localhost"), "{text}");
            assert!(out.resolve("localhost", port).await.is_err(), "{site:?}");
            let u = url::Url::parse(&url).unwrap();
            assert!(out.check_url(&u).is_err(), "{site:?}");
        }
        let vcs_only = Egress::new(&vars(&[
            ("FASTPROOF_EGRESS_ALLOW", format!("localhost:{port}")),
            ("FASTPROOF_EGRESS_ALLOW_IMPORTS", "*.example.org".into()),
            ("FASTPROOF_EGRESS_ALLOW_NOTIFICATIONS", "none".into()),
        ]))
        .unwrap();
        for (site, list) in [
            (CallSite::TestOpsImport, "FASTPROOF_EGRESS_ALLOW_IMPORTS"),
            (
                CallSite::NotificationPost,
                "FASTPROOF_EGRESS_ALLOW_NOTIFICATIONS",
            ),
            (CallSite::SmtpRelay, "FASTPROOF_EGRESS_ALLOW_NOTIFICATIONS"),
        ] {
            let err = vcs_only.at(site).request(Method::GET, &url).unwrap_err();
            assert!(err.to_string().ends_with(list), "{site:?}: {err}");
        }
        assert_eq!(
            seen.lock().unwrap().len(),
            1,
            "nothing else reached the host"
        );
    }

    /// Without feature lists every call site uses `FASTPROOF_EGRESS_ALLOW`, as before.
    #[tokio::test]
    async fn without_feature_lists_the_global_list_applies() {
        let (port, seen) = listener(NO_CONTENT.into()).await;
        let e = Egress::new(&vars(&[(
            "FASTPROOF_EGRESS_ALLOW",
            format!("localhost:{port}"),
        )]))
        .unwrap();
        for site in CallSite::ALL {
            let out = e.at(site);
            assert_eq!(out.list(), GLOBAL_LIST);
            let rb = out
                .request(Method::GET, &format!("http://localhost:{port}/"))
                .unwrap();
            assert_eq!(out.send(rb, 1024).await.unwrap().status, 204, "{site:?}");
        }
        assert_eq!(seen.lock().unwrap().len(), CallSite::ALL.len());
    }

    /// The addresses a name resolves to are checked against the call's own list when the
    /// connection is made: a feature whose list matches `localhost` only by a wildcard never
    /// connects to it, even though the global list names it exactly.
    #[tokio::test]
    async fn resolution_uses_the_list_of_the_feature() {
        let (port, seen) = listener(NO_CONTENT.into()).await;
        for f in Feature::ALL {
            let e = Egress::new(&vars(&[
                ("FASTPROOF_EGRESS_ALLOW", format!("localhost:{port}")),
                (f.variable(), "*".into()),
            ]))
            .unwrap();
            let out = e.at(site_of(f));
            let rb = out
                .request(Method::GET, &format!("http://localhost:{port}/"))
                .unwrap();
            let err = out.send(rb, 1024).await.unwrap_err();
            assert!(
                matches!(err, OutboundError::Denied(EgressError::Internal { list, .. }) if list == f.variable()),
                "{f:?}: {err}"
            );
            assert!(matches!(
                out.resolve("localhost", port).await,
                Err(OutboundError::Denied(EgressError::Internal { .. }))
            ));
            let exact = Egress::new(&vars(&[(f.variable(), format!("localhost:{port}"))])).unwrap();
            let out = exact.at(site_of(f));
            let rb = out
                .request(Method::GET, &format!("http://localhost:{port}/"))
                .unwrap();
            assert_eq!(out.send(rb, 1024).await.unwrap().status, 204, "{f:?}");
            assert!(out.resolve("localhost", port).await.is_ok());
        }
        assert_eq!(seen.lock().unwrap().len(), Feature::ALL.len());
    }

    /// A redirect to another host does not inherit the exact listing that lets a host be
    /// internal; a redirect on the same host keeps it.
    #[tokio::test]
    async fn a_redirect_to_another_host_only_reaches_public_addresses() {
        let (to, landed) = listener(NO_CONTENT.into()).await;
        let (from, _) = listener(format!(
            "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{to}/landed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        ))
        .await;
        let (same, _) = listener(format!(
            "HTTP/1.1 302 Found\r\nLocation: http://localhost:{to}/landed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        ))
        .await;
        let (named, _) = listener(format!(
            "HTTP/1.1 307 Temporary Redirect\r\nLocation: http://localhost:{to}/landed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        ))
        .await;
        let e = one(&format!(
            "localhost:{from}, localhost:{same}, localhost:{to}, 127.0.0.1:{to}, 127.0.0.1:{named}"
        ));
        let out = e.at(CallSite::NotificationPost);
        for start in [
            format!("http://localhost:{from}/hook"),
            format!("http://127.0.0.1:{named}/hook"),
        ] {
            let rb = out.request(Method::POST, &start).unwrap();
            let err = out.send(rb, 1024).await.unwrap_err();
            assert!(
                matches!(err, OutboundError::Denied(EgressError::RedirectInternal(_))),
                "{start}: {err}"
            );
            assert!(!err.to_string().contains("127.0.0.1"), "{err}");
            assert!(!err.to_string().contains("localhost"), "{err}");
        }
        assert!(landed.lock().unwrap().is_empty());
        let rb = out
            .request(Method::POST, &format!("http://localhost:{same}/hook"))
            .unwrap();
        assert_eq!(out.send(rb, 1024).await.unwrap().status, 204);
        assert_eq!(landed.lock().unwrap().len(), 1);
    }
}
