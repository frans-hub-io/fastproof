# Security

FastProof is secure by default: every API and UI route needs authentication, except `/healthz` (the main port
answers it too, with no more than that the process is alive), readiness and metrics on the separate operations
port, the sign-in flow itself and the API description (`/api/openapi.json` and the Swagger UI at `/api/docs`, the
same document as on this site).

## Authentication

| Method | Used by | Notes |
|---|---|---|
| Static tokens | Bootstrap, automation | `FASTPROOF_ADMIN_TOKENS_FILE`, one `name:role:sha256:<hex>` line per token; the role is granted globally. Prefer hashes: then the file holds no secret |
| Managed API tokens | CI, scripts, integrations | Created in the UI or with `POST /api/v1/tokens`; prefix `fp_`, mandatory expiry, scoped to projects, only the SHA-256 is stored, revocable; a token can only grant what its creator holds |
| API token sign-in | People in the UI without single sign-on | The token is pasted on the sign-in page, kept in session storage of that tab and sent as `Authorization: Bearer` to the API only (never in URLs); bearer requests need no CSRF header. Without OIDC, `/auth/login` redirects to that page; `GET /auth/config` tells the page whether SSO is configured |
| OIDC sign-in | People in the UI | Authorization code flow with PKCE, server-side sessions, `__Host-` cookies (`HttpOnly`, `Secure`, `SameSite=Lax`), logout at the provider |
| OIDC bearer JWT | Services with tokens from your identity provider | Enabled with `FASTPROOF_OIDC_API_AUDIENCE`; `iss`, `aud`, `exp`, `nbf` and the algorithm are checked |

Tokens are sent as `Authorization: Bearer <token>`. Unknown, expired and revoked credentials all get the same
`401` answer. Browser sessions must send `X-FransHub-Request: 1` on requests that change something, and
requests from a foreign `Origin` are refused.

### Sessions and changed rights

A session keeps the groups the provider gave at sign-in. What changes at the provider (a group taken away, an
account closed) applies at the next sign-in, at most `FASTPROOF_OIDC_SESSION_TTL` later (8 hours by default;
unused sessions end after `FASTPROOF_OIDC_SESSION_IDLE`, 1 hour). To apply it at once, end the sessions of the
person:

```http
DELETE /api/v1/admin/users/{name}/sessions
```

It needs the global `settings:write`, answers `{"ended": <sessions>}` and is in the audit log as
`user.sessions.end`. It ends sessions only: a person whose account is still open signs in again with the groups of
that moment, and managed API tokens stay valid until they are revoked. Bindings and roles of the
[access file](#access-file) are read at start, so a restart applies them to everybody. Bearer JWTs are valid until
their `exp`; keep their lifetime at the provider short.

### User names belong to one identity

Bindings (`user:<name>`), sessions and the audit log use the user name from `FASTPROOF_OIDC_USERNAME_CLAIM`. The
first sign-in of a name records which identity of the provider (`sub`) it is, and from then on the name belongs
to that identity, in the browser and for bearer JWTs alike: another one with the same name is refused (`loginError=identity_conflict` after a sign-in,
`403` for a bearer JWT), with a warning in the server log. The sign-in page then asks the person to turn to an
administrator and does not say why; the log and the audit log do. Names used before
0.2.4 are recorded at the first sign-in after the update, for the account that signs in. If that is not the right
person, give that account another name at the provider and release the name: the right person gets it at the next
sign-in.

When a name really passes to another identity, for example because the account was created again, an
administrator releases it. That ends its sessions, and the next sign-in records the name anew:

```http
DELETE /api/v1/admin/users/{name}/identity
```

Look at the bindings of the name first: they apply to whoever has it. `fastproof release-user <name>` does the
same with access to the database only, for the case that no administrator can sign in, and
`fastproof release-user --all` releases every name, for example after the accounts moved to a new directory
under the same issuer. Managed API tokens have names of their own and are not changed: revoke the ones a person
created when the person leaves.

Use a username claim that people cannot change themselves. `FASTPROOF_OIDC_BIND_IDENTITY=false` turns the check
off, for providers that do not keep `sub` stable. When the issuer URL changes, names are recorded anew for the new
issuer.

Some providers give one person another `sub` for every client (pairwise subjects). Then a person who signs in with
the browser is refused with a bearer JWT. `FASTPROOF_OIDC_PAIRWISE_SUBJECTS=true` is for them: bearer JWTs get a record
of their own, so the first bearer JWT with a name owns the name for bearer JWTs, whoever signs in with it in the
browser. Leave it off for every other provider.

## Roles and permissions

Permissions are `resource:action` strings:

| Permission | Allows |
|---|---|
| `projects:read` | See the project and its settings |
| `projects:write` | Create and delete projects (global only) |
| `launches:read` | See launches, results, attachments and history |
| `launches:write` | Create launches, upload reports and results, add attachments and log lines, change and finish launches. A launch that a caller with `cases:sync` started takes them only from such callers, and a [finished launch](../reference/api.md#finished-launches) only from the caller that created it or one with `cases:sync` |
| `launches:rerun` | Rerun tests of a launch in the project's CI ([Rerun](../guide/rerun.md)); starts pipelines with the stored CI token, so the `uploader` role (CI report tokens) does not have it |
| `results:triage` | Set defect types, comments and issue links; with `launches:write`, also rename and mark finished launches of others |
| `results:mute` | Mute and unmute results (quality gates ignore muted failures); also needs `results:triage` |
| `rules:write` | Manage triage rules |
| `settings:write` | Change project and server settings, delete launches; globally also end sessions of a person |
| `audit:read` | Read the audit log |
| `issues:write` | Create, link and stop following issues in the project's issue trackers ([issue trackers](../guide/issue-trackers.md)) |
| `cases:read` | See test cases, folders, fields, plans and their history |
| `cases:write` | Create, change and archive test cases and folders |
| `cases:import` | Import test cases from files and other tools |
| `cases:sync` | Let results uploaded with this permission into launches created with it update test cases from code ([code sync](../guide/test-management.md#code-sync)) |
| `plans:write` | Create, change, sync and archive test plans; reopen closed manual runs |
| `runs:execute` | Start launches from test plans and execute manual runs |
| `ai:propose` | Create work for people to review through MCP: AI draft cases, case suggestions, disabled triage rules ([agent tokens](../guide/mcp-copilot.md#agent-tokens)) |
| `tokens:read`, `tokens:write` | List and manage API tokens |

Built-in roles:

| Role | Permissions |
|---|---|
| `viewer` | `projects:read`, `launches:read`, `cases:read` |
| `tester` | `projects:read`, `launches:read`, `cases:read`, `runs:execute` |
| `uploader` | `projects:read`, `launches:read`, `launches:write`, `cases:read`, `cases:sync` |
| `editor` | everything of `uploader`, plus `launches:rerun`, `results:triage`, `results:mute`, `rules:write`, `cases:write`, `cases:import`, `plans:write`, `runs:execute`, `issues:write` |
| `agent` | `projects:read`, `launches:read`, `cases:read`, `results:triage`, `ai:propose` (tokens of AI agents; no mutes, no direct changes to cases; their triage is recorded as `source: ai`) |
| `admin` | `*` (every permission) |

A **binding** gives a role to a user, an OIDC group or a token, scoped globally, to a list of projects, or to
all projects (`*`, including projects created later). Project-scoped bindings never grant global-only
permissions such as `projects:write`.

CI tokens should have the `uploader` role on the projects they report to, and nothing more. Its `cases:sync`
lets launches of trusted branches update test cases from code; give pipelines of merge requests and forks a
custom role without it, as in the next section. Custom field
definitions, the code sync settings, purging cases and starting the backfill of cases need `settings:write`.

### Pipelines of merge requests

A pipeline of a merge request or a fork runs code nobody has reviewed yet, and its token can be read by that code.
Give it a role without `cases:sync`, and keep `uploader` for the pipelines of protected branches:

```yaml
roles:
  - name: mr-uploader
    permissions: ["projects:read", "launches:read", "launches:write", "cases:read"]
```

FastProof keeps the two apart by the permission of the token, not by the branch or commit a launch names:

- A launch that a token with `cases:sync` started is a **trusted launch**. A token without it cannot join it by its
  `externalId`, add results, uploads, attachments or log lines to it, change it or finish it (`409`, `launch_trusted`).
- A token with `cases:sync` never continues a launch that a token without it started. When such a launch holds its
  `externalId`, the token gets a new launch under that id. The other launch stays with its results: it loses the
  `externalId` (kept in the attribute `setAside.externalId`), and its name says that it was set aside. Jobs that start at the
  same time still share one launch.
- The creator of a launch is the token or account itself, not its name.
- From the first launch a token with `cases:sync` starts, a project has **trusted pipelines**, for good. From then on
  comparisons of trusted launches, the `baseline` of gate rules and `newErrors` use trusted launches only. A branch without
  one has no baseline.
- In such a project a launch that is not trusted sets no commit status when its branch or its commit belongs to a
  protected branch, and is not in the pass rate metric of one. Protected are the branches of `caseSync.branches`, the
  default branch and the baselines of the gates. FastProof asks the provider which branches have the commit; without a
  clear answer it sends no status and logs why. Comments in merge requests and statuses of their own commits work as before.
- Test cases are updated from code by trusted launches only ([code sync](../guide/test-management.md#trusted-launches)).

Launches started from a test plan belong to a person and take results from every caller with `launches:write`; starting one
does not make a pipeline trusted. The person can choose the `externalId`, and a pipeline that
starts with the same one adds its results to the launch of the plan: give `runs:execute` to people whose launches your gates
may count. A project whose tokens all lack `cases:sync` has no trusted pipelines, and every launch
counts as before. `FASTPROOF_LAUNCH_TRUST=off` turns these rules off, except for the last one; the server then logs a
warning at every start.

### Access file

Custom roles and bindings are read from the YAML file named by `FASTPROOF_ACCESS_FILE` (the Helm chart
renders it from `auth.access`):

```yaml
roles:
  - name: release-manager
    permissions: ["launches:*", "results:triage"]
bindings:
  - subject: group:qa
    role: editor
    scopes: [web, mobile]
  - subject: group:platform
    role: admin
    global: true
  - subject: user:alice
    role: viewer
    scopes: ["*"]
```

Errors in the file stop the server at start with a message naming the entry.

## What runs where

| Content | Where it is shown | What may run |
|---|---|---|
| Web UI, Swagger UI | The address of FastProof | Scripts of the release only; the page connects to its own origin and registers no workers |
| Logs, messages, Markdown, JSON, tables | The web UI, as text or sanitized HTML | Nothing |
| Images, video | The web UI, as `<img>` and `<video>` | Nothing |
| HTML, SVG and XML attachments | Downloaded, or opened in a sandbox without scripts | Nothing |
| HTML launch export | Downloaded | Nothing |
| Playwright traces | The trace viewer on [an address of its own](#trace-viewer), or `npx playwright show-trace` on the reader's computer | The page snapshots of the trace, in an origin without sessions, tokens or API |

## Trace viewer

A Playwright trace is a recording of web pages, and the viewer rebuilds those pages in the browser. So the viewer is not
part of the FastProof origin. Without further settings the UI offers the download of a trace and the command
`npx playwright show-trace <file>`.

Set `FASTPROOF_TRACE_VIEWER_URL` (`traceViewer.url` in the Helm chart) to open traces in the browser, for example
`https://fastproof-traces.example.net` for a server at `https://fastproof.example.com`:

- The same server answers it, by the `Host` of the request. It needs another **host name** than
  `FASTPROOF_PUBLIC_URL` (another port is not enough, because cookies do not know ports), DNS and a certificate.
- On that host there is only the viewer and the trace it was given: no API, no sign-in, no cookies, no UI.
- The viewer opens traces of this installation only, by the short-lived signed
  [media URL](../reference/api.md#attachment-content-and-media-urls) the UI asks for. It does not open files or other addresses.
- Use another **domain**, not only another name below the one of FastProof: browsers treat `traces.example.com` and
  `fastproof.example.com` as one site, so they can share cookies, also those other applications set for `example.com`. A name
  below the same domain works, and is the second choice; a name below the one of FastProof itself is not recommended, and
  the server logs a warning.
- Images in a recorded page can come from the site that was recorded: the browser of the reader then asks that site for them.
- The proxy in front must pass the `Host` header unchanged and must not add single sign-on cookies to this name.

## Attachments are data

Uploaded reports are never executed on the server, and attachments are served so that they cannot run in the
FastProof origin:

- Only principals that can read the project can fetch its attachments.
- Every attachment response carries `X-Content-Type-Options: nosniff` and
  `Content-Security-Policy: sandbox; default-src 'none'`.
- A browser cannot load an attachment as a script, a worker, a style sheet or a plugin (`403`).
- Names of attachments are kept on one line, without control characters and characters that change the text
  direction; titles of tests and steps lose the characters that reorder text.
- HTML, SVG and XML attachments are always served as downloads (`Content-Disposition: attachment`), as is
  any attachment requested with `?download=1`.
- HTML descriptions from reports are sanitized before they are stored.
- Masked and hidden test parameters are used for test identity only and never returned.
- Test case texts are stored as Markdown and rendered on the server: raw HTML becomes text, links work only for
  `http`, `https` and `mailto`, and images only for attachments of the same project.
- Manual run attachments and case attachments are served by the same rules as launch attachments.
- Content is served as long as a launch, test case or manual run that exists refers to it. What was only in a
  deleted launch, a purged case or a deleted project answers `404` from then on, by the API and by media URLs;
  cleanup removes the stored files later. Copies that browsers already hold are not recalled.
- Content is immutable and addressed by its SHA-256, so it is served with a strong `ETag` and
  `Cache-Control: private, max-age=31536000, immutable`; every status (200, 206, 304, 416) keeps the
  sandboxing headers.
- A [media URL](../reference/api.md#attachment-content-and-media-urls) lets a `<video>` or `<img>` element
  load one attachment without an `Authorization` header or cookie. Its token is encrypted (AES-256-GCM under a key
  derived from a database secret and a secret held outside the database), stands for one attachment of one project
  and is valid until its `expiresAt`: 5 minutes by default, one hour at most, and never beyond the session or
  bearer token of the caller. Each request checks that the attachment is in use and that the principal that asked
  still reads the project. Every refusal is the same `404`. Media responses are cacheable only until
  `expiresAt`, and at most `FASTPROOF_MEDIA_MAX_STREAMS` bodies stream at once per replica.
- The token is removed from the request path before FastProof logs or traces it, and metrics label the route as
  `/api/v1/media/{token}`. The token is part of the URL path, so reverse proxies and ingress controllers in front
  of FastProof record it in their access logs for as long as the URL is valid; give those logs the same
  handling as other credentials.

## Limits

Every parser has size, depth and count limits, and one byte budget per upload covers all expansions. See
[Limits](limits.md).

## Transport and secrets

- Terminate TLS at your gateway or ingress, or serve it directly with `FASTPROOF_TLS_CERT_FILE` and
  `FASTPROOF_TLS_KEY_FILE` (optionally requiring client certificates).
- Connect to PostgreSQL with `sslmode=verify-full` and `FASTPROOF_DATABASE_CA_FILE`; to S3 over HTTPS with
  `FASTPROOF_S3_CA_FILE` for a private CA.
- Pass secrets as files (`*_FILE` variables). The Helm chart mounts every secret as a file, never as an
  environment variable, except the optional Valkey URL.
- Secrets are redacted from logs and never returned by the API.
- Project secrets (integration tokens, webhook keys) are encrypted at rest with AES-256-GCM under the key in
  `FASTPROOF_SECRETS_KEY_FILE`, bound to their project, name, purpose and destination origin, and write-only
  through the API. A secret is used only for its purpose and sent only to its origin, so pointing a setting at
  another URL needs the secret written again ([Project secrets](../guide/notifications.md#project-secrets)).
  Rotate the key as described in [Secrets key rotation](configuration.md#secrets-key-rotation).
- Integrations reach only the hosts in `FASTPROOF_EGRESS_ALLOW` (empty by default: no outbound calls), or in the
  list of their feature when one is set (`FASTPROOF_EGRESS_ALLOW_VCS`, `_TRACKERS`, `_CI`, `_NOTIFICATIONS`,
  `_IMPORTS`, `_FASTMOCK`; see [Egress per feature](configuration.md#egress-per-feature)). Give internal hosts
  only to the features that need them. An entry with a port allows only that port. Names matched only by a
  wildcard must resolve to public addresses, checked when the connection is made; every redirect is checked
  again against the same list, loses credential headers when it leaves the origin and reaches only public
  addresses when it leaves the host; calls that carry a token (GitLab, GitHub, trackers, CI, FastMock) or a
  credential URL (Microsoft Teams workflows) do not follow redirects, and proxies from the environment are
  ignored. Errors of denied calls do not name the host.
- Merge request comments and commit statuses go only to the repository pinned in the project settings, and text
  from launches is escaped in them.
- Webhooks are signed with HMAC-SHA256 over a timestamp and the body (`X-FastProof-Timestamp`,
  `X-FastProof-Signature`); verify the signature, the timestamp and the delivery id on the receiving side
  ([Webhook](../guide/notifications.md#webhook)).
- Notification targets and integration URLs in the project settings are shown only to callers with
  `settings:write`; changes of those URLs are audited with the old and the new value. URLs that are
  credentials (Slack incoming webhooks, Microsoft Teams workflows) belong in project secrets; Teams accepts
  nothing else.
- Keep port 9090 (metrics, health, readiness) inside the cluster: it has no authentication, and the metrics name
  projects and branches. The Helm chart keeps it off a Service of type `LoadBalancer` or `NodePort`. Inside the
  cluster every pod can reach it until you set `networkPolicy.enabled: true`, which allows it only from the
  namespace of `networkPolicy.ingress.metrics` ([NetworkPolicy](helm.md#networkpolicy)).

## Audit

Every change (projects, launches, triage, rules, settings, tokens, sign-ins, test cases, plans, manual runs,
imports and exports) is recorded with who, what, when
and the project. Failed sign-ins of nobody known are recorded up to 100 at once and 10 per second per replica; the
server log and the metrics have all of them. Admins read the audit log in the UI or with `GET /api/v1/audit`.

## Container image

The image `franshub/fastproof` is built on `gcr.io/distroless/static-debian13:nonroot`: one static binary,
CA certificates and time zone data, no shell and no package manager. It runs as UID 65532 and works with a
read-only root filesystem, all capabilities dropped and the `RuntimeDefault` seccomp profile, which is what
the Helm chart sets.

### Verify the image

Every release image is signed keyless with [cosign](https://docs.sigstore.dev/cosign/) by the release workflow
of the tag. Check the signature, and with it the digest of the image index:

```sh
version=0.2.4
cosign verify "docker.io/franshub/fastproof:$version" \
  --certificate-identity "https://github.com/frans-hub-io/fastproof/.github/workflows/release.yml@refs/tags/v$version" \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com
```

The output names the signed digest (`docker-manifest-digest`). Pull and deploy by that digest
(`docker.io/franshub/fastproof@sha256:...`), so what runs is what was verified:

```sh
digest=$(cosign verify "docker.io/franshub/fastproof:$version" \
  --certificate-identity "https://github.com/frans-hub-io/fastproof/.github/workflows/release.yml@refs/tags/v$version" \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com \
  | jq -r '.[0].critical.image."docker-manifest-digest"')
echo "$digest"
```

The SBOM (SPDX 2.3) and the build provenance (SLSA v1) of each architecture are BuildKit attestations stored in
that same image index, not separate cosign attestations: `cosign verify-attestation` finds none. The signature
covers them, because the signed index lists them by digest. Read them from the verified digest:

```sh
docker buildx imagetools inspect "docker.io/franshub/fastproof@$digest" --format '{{ json .SBOM }}' > sbom.json
docker buildx imagetools inspect "docker.io/franshub/fastproof@$digest" --format '{{ json .Provenance }}' > provenance.json
jq -r '."linux/amd64".SLSA.buildDefinition.externalParameters.request.args' provenance.json
```

The provenance names the workflow run that built the image (`runDetails.builder.id`) and the build arguments,
among them `build-arg:VERSION` and `build-arg:REVISION`, the commit of the tag.

## Reporting a vulnerability

Please report vulnerabilities privately through
[GitHub private vulnerability reporting](https://github.com/frans-hub-io/fastproof/security/advisories/new),
not in public issues. See [SECURITY.md](https://github.com/frans-hub-io/fastproof/blob/main/SECURITY.md) for
what to include and what to expect.
