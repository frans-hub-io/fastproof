# Release notes

## 0.2.4

Published as `docker.io/franshub/fastproof:0.2.4` for `linux/amd64` and `linux/arm64`; Helm chart
`fastproof` 0.2.4. Security release with three migrations, and new versions of the reporters.

Before the upgrade read [Upgrading](operations/upgrading.md#024-trace-viewer-on-its-own-address-trusted-launches). What
needs somebody:

- **Trace viewer.** To keep opening Playwright traces in the browser, give the viewer a host name of its own.
- **People.** Everybody signs in once more, and opens FastProof itself before any link to `/trace/`.
- **Pipelines.** Jobs of one pipeline need the same kind of token: all with `cases:sync` or all without it. Protected
  branches report with `cases:sync`.
- **Commit statuses.** The `vcs` token must be able to read the repository.
- **Single sign-on.** Each user name belongs to one identity of the provider: accounts that share a name need names of
  their own. Set `FASTPROOF_TRUSTED_PROXIES` when a proxy is in front.
- **Helm.** With a Service of type `LoadBalancer` or `NodePort`, scrape metrics from `<release>-fastproof-ops`.
- **Reporters.** Update the packages, and send saved sessions of older ones with `flush`.

Reports and attachments:

- **Trace viewer on its own address.** Traces open on a second host name, apart from the application
  (`FASTPROOF_TRACE_VIEWER_URL`, `traceViewer.url` in the chart). Without it the UI offers the download and the
  `npx playwright show-trace` command. The first page after the upgrade removes what the old viewer left in the browser.
- **Deleted content is gone at once.** An attachment that only a deleted launch, a purged test case or a deleted project
  used answers `404` from then on, in the API and under media URLs, and so do exports of a deleted launch. Content that
  another launch, case or manual run uses stays.
- **Media URLs** are encrypted, so they do not show who asked for them.
- **Names and types.** Attachment names from all report formats stay on one line without direction marks, and titles of
  tests and steps lose characters that reorder text. The same file attached with different content types in one upload
  keeps each of them. Attachments do not load as scripts, workers, style sheets or plugins.
- **Times.** Durations outside 0 to 10 years and times that do not fit are left out. A result that starts more than five
  minutes in the future gets the time it arrived.

Launches:

- **Trusted launches stay trusted.** A launch started with a `cases:sync` token takes joins and writes only from tokens with
  that permission (`409 launch_trusted`), and such a token never continues a launch started without it: it gets its own. Once
  a project has such launches, baselines, `newErrors`, the pass rate metric and commit statuses of protected branches follow
  only them. See [Pipelines of merge requests](operations/security.md#pipelines-of-merge-requests).
- **Finished launches take writes by one rule.** Attachments, direct uploads, log lines and `PATCH` follow the rule of
  uploads and results: the caller that created the launch or one with `cases:sync`, otherwise `409 launch_finished`. `PATCH`
  is also open to `results:triage`. See [Finished launches](reference/api.md#finished-launches).
- **The creator of a launch is the token or the person, not the name.** A new token with the name of a revoked one is
  another caller.

Sign-in and administration:

- **A user name belongs to one identity of the provider.** The first sign-in or bearer JWT with a name records its `sub`;
  another identity with that name is refused until an administrator releases it. See
  [User names belong to one identity](operations/security.md#user-names-belong-to-one-identity).
- **End the sessions of a person** with `DELETE /api/v1/admin/users/{name}/sessions`, for example after a role was taken away
  at the provider.
- **Sign-ins under way** are kept in an encrypted cookie instead of on the server, and have no limit any more. Requests to
  the provider are limited at a time, with a line of its own for each client. See
  [Sign-in](operations/configuration.md#sign-in).
- **The sign-in page** says why a single sign-on did not work and whom to ask.

Integrations and operation:

- **Webhook signing keys have an origin.** Writing a secret with the purpose `webhook` names the origin it is for. See
  [Project secrets](guide/notifications.md#project-secrets).
- **Tracker webhooks.** Only calls that prove the secret count towards the limit of 120 a minute.
- **Outbound calls.** A denied call to a name that only a wildcard lists gives one error text; the server log has the exact
  reason.
- **Helm.** The `ops` port is not on a Service of type `LoadBalancer` or `NodePort`; it has a headless Service of its own.
- **Logs.** Errors of the S3 store are logged without the address of the request.
- **Jobs.** A job that stops with an internal error releases its lease at once and is tried again. Video preparation reads
  files with very many boxes within its memory limit.

CLI and reporters:

- **Addresses.** Repository and job addresses from the CI system are sent without user name, password, query and fragment.
  Direct uploads go only to `https://` addresses (`http://` when `FASTPROOF_URL` is http too) and, from the CLI, follow no
  redirects.
- **A run sends only its own saved sessions**: those the same user recorded for the same `FASTPROOF_URL` and project with the
  same token. It says how many others stay, why, and what to do; `flush` does the same and ends with exit code 1 when a
  session is left. See [Offline spool](guide/reporters.md#offline-spool).
- **The spool directory is private** (mode 0700, with a `.gitignore`) and cannot be a link.
- **A reporter never fails a test.** Odd arguments, unreadable files, a full disk and unexpected answers of the server give a
  warning. A result or attachment that can be neither sent nor saved is always named.
- **The end of a run** keeps to `FASTPROOF_FLUSH_TIMEOUT_MS` also when the server answers slowly; results without an answer
  are saved. The time limit for an attachment sent through the server grows with its size.
- **Plain logs.** Text from the server and from saved sessions is printed as one plain line in the CI log.
- **Warnings** when a token is sent over `http://` to another machine, or given to the Java reporters as a system property.
- **Packages.** Version 0.1.1 of all reporters except `@franshub/fastproof-vitest`, which stays at 0.1.0 and gets the
  changes with `@franshub/fastproof-playwright` 0.1.1. They work with servers 0.2.3 and 0.2.4.

## 0.2.3

Published as `docker.io/franshub/fastproof:0.2.3` for `linux/amd64` and `linux/arm64`; Helm chart
`fastproof` 0.2.3. No migrations.

- **New look of the web UI.** Colours, type, the product mark and icons follow the new FransHub design, in the dark
  and the light theme.
- **Dashboards.** The duration labels of the charts stay on one line.
- **Dependency update.** ammonia 4.2.7 fixes RUSTSEC-2026-0716. FastProof was not affected: it does not allow the tags
  the problem needs.
- **Documentation.** The guides show the main screens.

## 0.2.2

Published as `docker.io/franshub/fastproof:0.2.2` for `linux/amd64` and `linux/arm64`; Helm chart
`fastproof` 0.2.2.

Fixes found by following the documentation as a new user: the Swagger UI before sign-in, plain logs in containers,
attachment counts, a broken address and MCP answers. No migrations.

- **The API description is public.** `GET /api/openapi.json` answers without a token, like the same document on
  this site, so the Swagger UI at `/api/docs` (linked from the sign-in page) loads before sign-in instead of
  failing with `401`. The Swagger UI no longer calls the external validator, which the page's content security
  policy blocked. See [API](reference/api.md).
- **Plain text logs in containers.** With `FASTPROOF_LOG_FORMAT=text`, log lines carry colour codes only when
  stdout is a terminal, so `docker logs`, `kubectl logs` and log collectors get plain text. `NO_COLOR` turns
  colours off on a terminal too.
- **Upload counts name unique attachments.** Attachments with the same content are stored once, so an upload of
  two identical screenshots stored one attachment and the CLI printed `1 attachments`. Uploads now also count the
  references (`counts.attachmentRefs` in the upload API), and the CLI and the launch page say
  `1 unique attachment (2 references)`, with singular and plural forms.
- **`/p/<project>/launches` opens the launches.** The address showed "Page not found"; it now leads to the
  project's launch list (`/p/<project>`).
- **MCP answers stay valid JSON.** An answer of `get_result` or `result_logs` above 256 KiB (long messages,
  traces or output) was cut in the middle of its JSON; now long texts are cut first, then long lists, and the
  answer says `"truncated": true`. Every tool argument has a description in `tools/list`, and the `launches`
  argument of `simulate_gate` declares its range 1 to 200. See [MCP server](guide/mcp-copilot.md).
- **GitHub releases.** Each release tag gets a GitHub release with its section of these notes, the image digest
  and a link to [Verify the image](operations/security.md#verify-the-image).

## 0.2.1

Published as `docker.io/franshub/fastproof:0.2.1` for `linux/amd64` and `linux/arm64`; Helm chart
`fastproof` 0.2.1.

This release corrects the published OpenAPI document (`openapi.json`, also in the API reference on this site)
so that it describes what the server accepts and returns. **The server does not change**: no migrations, no new
behaviour, and requests that worked on 0.2.0 work the same. The API itself is the same; only its description is.
A gateway or WAF that validates requests against `openapi.json` no longer sees valid traffic as a violation (a
WAF that replayed real traffic against the corrected document reported no violations caused by the document, down
from about ninety).

What changed in the document, by operation:

- **Raw bodies.** `POST .../launches/{id}/uploads`, `POST .../launches/{id}/attachments`,
  `POST .../cases/{n}/attachments` and `POST .../run-items/{itemId}/attachments` take the file as the raw body.
  It was described as an array of integers; it is now `type: string, format: binary`, and it is accepted with any
  content type (`application/octet-stream` and `*/*`).
- **Multipart bodies.** `POST .../launches/{id}/uploads` also accepts `multipart/form-data` with a `file` part.
  `POST .../imports` accepts `multipart/form-data` with `file`, `options` (an `ImportOptions` JSON part) and an
  optional `attachments` zip, next to its JSON body. `POST .../imports/preview` (part `file`) and
  `POST .../history-imports` (parts `history`, `historyTrend`, `durationTrend`, `categoriesTrend`,
  `retryTrend`) were described as an array of integers; they are now objects with those parts.
- **Results and logs.** `POST .../launches/{id}/results` takes one `ReportResult` or an array of them as JSON (the
  new schema `ResultsBody`), and `POST .../launches/{id}/results` and `.../logs` take NDJSON as
  `application/x-ndjson`, `application/ndjson` or `application/jsonl`.
- **Writing cases.** `POST` and `PUT .../cases`, `POST` and `PUT .../shared-steps`, and `POST` and `PATCH
  .../case-fields` no longer require the fields the server fills in (`CaseStep.id`, `CaseLink.name` and `type`,
  `FieldOption.archived`, and empty lists such as `steps` and `links`). Their request bodies use the new schemas
  `CaseBodyWrite`, `CaseStepWrite`, `CaseLinkWrite` and `FieldOptionWrite`; responses keep `CaseBody`,
  `CaseStep`, `CaseLink` and `FieldOption`.
- **Authentication.** `GET /api/v1/me` may be called without a token (it answers 401), which the UI does before
  sign-in; it is described with `security: [{}, {bearer}]`.
- **New operations in the document.** `GET /auth/config` (`auth_config`), `GET /healthz` (`healthz`) and the
  ReportPortal endpoints under `/rp/api/...` (`rp_*`, 17 operations with their `Rp*` schemas), which the server
  already served. Existing `operationId` values are unchanged, and no operation or schema was removed.
- Every response has a `description`, so the document validates as OpenAPI 3.1.

Security: dependency updates. `serde_json` 1.0.154 is replaced by 1.0.157, which fixes RUSTSEC-2026-0649,
RUSTSEC-2026-0650 and RUSTSEC-2026-0659 (JSON parsing of untrusted input), and `serde` 1.0.229 (yanked) by 1.0.230.
`lettre` 0.11.24 is replaced by 0.11.26 (with `email-encoding` 0.4.3 to 0.4.4), which fixes RUSTSEC-2026-0665 to RUSTSEC-2026-0669 in the SMTP client. No other dependency changes.

### Upgrading

No migrations and no server changes: replace the image (or the chart's `image.tag`). Regenerate API clients
from the new document and reload it in gateways that validate against it; see
[Upgrading](operations/upgrading.md#021-openapi-document-matches-the-wire).

## 0.2.0

Published as `docker.io/franshub/fastproof:0.2.0` for `linux/amd64` and `linux/arm64`; Helm chart
`fastproof` 0.2.0. The first stable release of FastProof.

FastProof is a self-hosted platform for test reports and test management. It stores the results of your test
runs, shows them live while a run is in progress, and keeps the cases, plans, runs and requirements that the
results belong to, in one place and on your own infrastructure. It takes Allure results and ReportPortal agents
as they are, and it has an API and an MCP server for AI agents.

Highlights since 0.1.0:

- **Reports.** Allure results and ReportPortal agents report into projects; launches, trends, history,
  flakiness, attachments and gates for CI.
- **Live streaming.** Results appear while the run is going, over Kafka for large installations.
- **Storage.** PostgreSQL with optional ClickHouse for analytics and OpenSearch for search.
- **Test management.** Cases with parameters and shared steps, plans, runs, requirements and coverage, review
  of cases, and FPQL, a query language over all of it.
- **ReportPortal compatibility.** The official ReportPortal agents report to FastProof without changes.
- **Own reporters.** For JavaScript (Jest, Vitest, Playwright, Cypress), Python (pytest), JVM and .NET.
- **FastProof Analysis.** Unique errors, clustering of failures and automatic triage across launches.
- **MCP for AI agents.** Read and manage reports and test management data from an AI assistant.
- **Security hardening.** Per-feature egress control, signed images with SBOM and provenance, and a reviewed
  threat surface for ingestion and the API.

Changes since 0.2.0-rc.2:

- **pytest reporter and Allure enhancer together.** With both `pytest-fastproof` and `fastproof-allure-pytest`
  installed, the `fastproof_trace` fixture and `fastproof.trace()` could come from different plugins depending on
  the order pytest loaded them, so a test comparing them failed. Both now share one trace context. A failed or
  broken result now always carries a message (the exception type, or the phase that failed, when there is no text).
  Update both reporter packages; no server change.
- The release workflow retries the signature check of the published images.

### Upgrading

From 0.2.0-rc.2, replace the image: 0.2.0 adds no migrations. From earlier versions, apply the sections of the
releases in between; see [Upgrading](operations/upgrading.md#020-first-stable-release).

## 0.2.0-rc.2

Published as `docker.io/franshub/fastproof:0.2.0-rc.2` for `linux/amd64` and `linux/arm64`; Helm chart
`fastproof` 0.2.0. This is a release candidate. Read [Upgrading](operations/upgrading.md#020-rc2-writer-aware-gates-and-pytest-error-messages)
before you upgrade: the release adds migrations `0802`, `1020` and `1200`, and the error messages of ReportPortal
pytest results change, which splits some unique errors once.

### New

- **Replicas report their roles.** `GET /api/v1/admin/replicas` lists the roles of every replica (`roles`:
  `api`, `ingest`, `writer`, `sink`, `scheduler`, `analysis`; empty for replicas of older versions). Migration
  `1020` adds the column.
- **Error messages of Python results from ReportPortal agents.** The pytest agent logs the pytest traceback as
  the ERROR line, and its first line is source code (`def test_fail():`, `@pytest.fixture`, `self = <...>`), so
  that line became the error message and the fingerprint: a setup error and a teardown error were one unique
  error and one cluster. The message is now the exception line: the first line of the last block of pytest's
  `E   ` lines, with the exception type put in front when pytest leaves it out (`AssertionError: assert 0 >= 2`,
  as `allure-pytest` reports it); for a plain Python traceback (`Traceback (most recent call last):`) the line
  after the last frame; for a skip, its reason (`Skipped: not today`). The whole text stays the trace. Messages
  of the Java, JavaScript and Robot Framework agents do not change.
- **Bench guard and `bench tm`.** `fastproof bench`, `bench tm` and `bench analysis` count only replicas that
  serve the API (role `api`, or a replica of an older version that does not report roles) seen in the last two
  minutes, so they no longer refuse installations with `roles.split` (the chart's Kafka setup). `bench tm` sends
  at most `--heavy-parallel` plan coverage requests at once (default 4, or `FASTPROOF_HEAVY_QUERIES_PER_CALLER`
  when set where the bench runs), so `--read-parallel 8` no longer ends in `429`s; a `429` is sent again after its
  `Retry-After` (up to 5 times) and the report counts the retried requests.
- **Coverage page.** The default scope no longer says "(0 launches)": it counts the last result of each case,
  not launches.

### Fixes

- **Kafka mode: quality gates waited only until the results were in Kafka, not until they were stored.** With
  `FASTPROOF_INGEST_MODE=kafka` the server answers `POST .../results`, marks an upload processed and takes live
  results of reporters as soon as they are in Kafka, while the writers store them a moment later. A launch
  finished in that window was evaluated on part of its results: `fastproof launch finish` followed by
  `fastproof gate --wait` could exit `0` (`passed`) with a fraction of the results stored and the launch failing
  seconds later, and the dispatcher stored that early verdict for notifications, merge request comments and
  commit statuses. Only `fastproof upload --finish` avoided it. Results accepted and not stored yet are now a
  pending source of their launch, like the results of ReportPortal agents: the new `Launch.writerPending` counts
  the partitions that still hold some, and until it is 0 the gate stays `pending`, the stored verdict,
  notifications and VCS statuses wait, analysis waits and merges answer `409 launch_busy`. The wait ends at the
  latest `FASTPROOF_KAFKA_WRITER_WAIT_SECONDS` (default 300) after the last result of the launch was accepted;
  an evaluation past it is logged and counted in `fastproof_kafka_writer_wait_overdue_total`.
  `fastproof launch finish` waits for these results too (within `--timeout`) before it prints the counts, and
  `fastproof gate --wait` with an older CLI gets the final verdict. Direct mode is unchanged. Adds migration
  `0802` (table `kafka_result_marks`).
- **Kafka mode: consumers reset their offsets at every start after the broker lost a partition's records.** A
  consumer whose committed offset was no longer in the log reset to the earliest offset in memory but stored the
  new position only with the next record, so a partition that got no record since (for example after the broker's
  data was reset, or the bundled broker was replaced) logged "offset is beyond the end of the log" at every start
  of every replica. Worse, once one record arrived while the consumer was down, the stale offset was valid again
  and the next start skipped that record (an upload stayed queued). The reset is now stored at once, an offset
  stored without the record before it (versions before 0.2.0-dev1 did not note it) gets that record noted at the
  next start, so a topic created again later is still recognised, and the warning says whether the offset was past
  the end of the log or before its start (retention). Nothing changes for consumers whose offsets are in the log.
- **New launches are analysed before the upgrade backfill.** When analysis is first turned on (or comes with an
  upgrade), the newest 20 finished launches of every project are queued as `backfill`. They were all due at
  once and the oldest was claimed first, so launches finished after the upgrade waited behind the whole
  backfill (8 minutes behind 143 launches in an upgrade test; hours with hundreds of projects). Launches queued
  because they finished or were recomputed are now claimed before any backfill row, the backfill takes the
  newest launch of every project before the second newest of any, and a backfill launch that finishes again
  (a merge, late results) moves to the normal lane.

### Speed

Test management at 200,000 cases:

- **Case lists of a folder with its subfolders stay fast in large projects.** A list filtered by a folder and its
  subfolders (`folder=...&recursive=true`, or `folder in subtree(...)` in FPQL), sorted by number, walked the
  whole project in number order when the folder held few cases: on a project of 200,000 cases a page took about
  200 ms on a development machine and close to two seconds on a database with one CPU. The list now looks up the
  folders of the subtree first (up to 1,000 of them) and lets PostgreSQL choose between the folder index and the
  number order with them in hand; the same page takes about 10 to 20 ms. The cases listed do not change.
- **Faster FPQL counts and lists.** `tag ~ text` no longer unnests the tags of every case, and `hasParameters`
  reads a new partial index instead of the stored body of every case the other conditions leave. At 200,000
  cases, query validation with the count (`POST /query/validate`) of a query with `tag ~` takes about 30 % less
  time, and lists and counts with `hasParameters` and a custom field about a half to a sixth of it.
- **Coverage in the default scope reads each case once.** The coverage page and its exports took the linked
  cases and then their last results in a second pass over the same cases; one pass now does both (p95 about a
  quarter to a third lower with 25,000 links at 200,000 cases). Migration `1200_perf_index_cases_parameters`
  builds the partial index `cases_parameters` concurrently.

### Upgrading

See [Upgrading](operations/upgrading.md#020-rc2-writer-aware-gates-and-pytest-error-messages). From 0.2.0-dev2,
apply the 0.2.0-rc.1 and 0.2.0-rc.2 sections both.

## 0.2.0-rc.1

Published as `docker.io/franshub/fastproof:0.2.0-rc.1` for `linux/amd64` and `linux/arm64`; Helm chart
`fastproof` 0.2.0. This is a release candidate. Read [Upgrading](operations/upgrading.md#020-rc1-reportportal-test-management-and-fastproof-analysis)
before you upgrade: the release adds migrations `0830`, `0900` to `0912`, `0920` and `1000` to `1012`, and two replica
gates that hold new data formats back until every replica runs this version.

### ReportPortal compatibility

- **ReportPortal agents report to FastProof.** The official ReportPortal agents (Java JUnit 5 and TestNG, pytest,
  Robot Framework, Playwright and the others built on the ReportPortal clients) report into a FastProof project
  without changes to the tests: point their endpoint at `https://<your FastProof>/rp`, set the project and use a
  FastProof token with the `uploader` role as the API key. Both API versions (`v1`, `v2`) work. Test items become
  results, retries become attempts of one result (a test that passes on retry is flaky, not two tests), nested
  steps become steps, log lines become live logs, files become attachments, and Playwright traces open in the
  trace viewer. Failure messages come from the ERROR log lines, also when the agent sends them shortly after the
  launch finish. Shards and parallel jobs can report into one launch started with `fastproof launch start`.
  ReportPortal project names map to FastProof projects through the `rp.aliases` project setting. An `issue` sent by
  the agent becomes triage when the token may triage, otherwise a label; its external issues become issue links.
  The endpoint is on by default and is tuned with the `FASTPROOF_RP_*` settings (Helm values `server.rp.*`). Only
  reporting is covered: dashboards, the analyzer, Quality Gates and the rest of the ReportPortal UI API answer
  `501`. See [Migrating from ReportPortal](guide/migrating-from-reportportal.md). The release adds migration
  `0830`.
- **Import from ReportPortal.** `fastproof rp import` reads launches from a ReportPortal server through its API
  (read-only; the API key comes from `RP_API_KEY` or a file) and replays them into a FastProof project with their
  original ids and times, so the imported history and new reports from the same agents form one series per test.
  By default it takes the last 90 days, log lines at WARN and above and attachments of failed tests up to 64 MiB;
  `--dry-run` counts what would be imported, and an interrupted import continues from its state file. See
  [Migrating from ReportPortal](guide/migrating-from-reportportal.md).

- **Finishing launches and late results.** Finishing a launch through the native API or the CLI
  (`fastproof launch finish`) also finishes the ReportPortal launches that joined it, and Python agents' launches
  are held from their first test, so late ERROR lines are kept. The finish itself is immediate (`finished`,
  `launch.finished` emitted at once), but the results of agents that joined (held ones, failed ones still waiting
  for their error text, open tests) are written after it. The launch counts them in the new `Launch.rpSettling`
  field, and until they are written its quality gate stays `pending`, the stored verdict, notifications, merge
  request comments and commit statuses wait, analysis waits and merges answer `409 launch_busy`. The wait ends at
  the latest the finish grace plus the error wait plus the settle time plus 60 seconds after the agent's last call,
  and 30 minutes after the finish whatever the agent does; a stuck one stops counting then, with a warning and
  `fastproof_rp_settle_overdue_total`. Before, `gate --wait` could pass a launch whose failed test was written a
  few seconds later.
  - `fastproof gate` **without** `--wait` may exit `2` (pending) right after the finish of such a launch. Keep
    `--wait`, as the CI recipes do.
  - `fastproof launch finish` waits for the agents within its `--timeout` and prints the final counts (or says how
    many are still settling); `upload --finish` does the same, `watch --finish` prints the note.
  - A finish with `--status interrupted` writes the agents' results at once. A shard whose first call comes after
    the native finish is closed after the finish grace without calls (at least 15 s), not after the 1 h idle
    timeout.
  - Through `/rp`, such a launch reads `IN_PROGRESS` until its agents are done. Only a caller that may add to a
    finished launch (its creator, or a token with `cases:sync`) can join it; others get `409`.
  - A test that an agent starts after its launch was settled is no longer lost: the launch counts as settling again
    and the test is written when the agent goes quiet. ReportPortal launches waiting for open tests no longer keep
    other launches from finishing.
  - In Kafka mode an agent's launch is settled only once the writer stored its results. Consumers of the `events`
    topic still get `launch.finished` at the finish.
  - See [Migrating from ReportPortal](guide/migrating-from-reportportal.md#timing).

### Reporters

- **JVM and .NET.** New reporters for JUnit 5 and TestNG (Java, without dependencies in the core) and for NUnit
  and xUnit v3 (.NET), with live results and logs, retries as attempts, an offline spool with `flush`, secret
  masking and, for .NET, test plans. See [Reporters](guide/reporters.md).
- **Security: reporters verify the offline spool before sending it.** The `flush` of the Playwright, Vitest, Jest,
  Cypress and pytest reporters (and of the new JUnit 5, TestNG, NUnit and xUnit reporters) sends only attachments
  whose content matches their recorded hash, never follows links in the spool directory and skips sessions with
  an invalid project key. Update the reporters; no server change is needed.
- **Fixes from smoke testing.** The exported HTML report stacks each result as a card on a phone (it was a
  table with one character per line in the Suite column; the print layout is unchanged). `fastproof upload --wait`
  prints the launch counts only after the results are stored (it waits up to `--timeout` and says so when the
  counts are not final). `fastproof export --format pdf` names the browser it ran, its exit status and the last
  lines of its error output, and says how to pass a working one. Dashboard widgets no longer leave an empty gap
  below short cards on a phone.

### Test management

- **Shared steps.** A library of reusable steps with versions, references in cases, pins in runs, and extract,
  inline and refresh. See [Shared steps](guide/shared-steps.md).
- **FPQL.** A query language for test cases with saved queries, usable in lists, bulk actions, exports and plans.
  See [Query language](guide/query-language.md).
- **Workflows and review.** Case workflows with guarded transitions, and reviews of case and shared step
  versions with a review queue and batch review. The new permission `cases:review` (the `editor` role has it)
  allows approving. See [Workflows and review](guide/workflows-and-review.md).
- **CI from a plan.** `fastproof plan run` and the plan page start the autotests of a test plan in CI, one launch
  per environment, dispatched to GitHub, GitLab or a webhook. See [Manual runs](guide/manual-runs.md).
- **Data-driven cases.** Cases carry parameters with rows entered by hand or generated (all combinations or
  pairwise). A run executes one iteration per row; iterations show in run reports and earlier runs, defects can
  be opened per iteration, and each iteration lands on the same series as an automated test with those
  parameters, so history and flaky detection treat both alike. See [Parameters](guide/parameters.md).
- **Requirements and coverage.** A requirement tree with manual, code and AI-proposed links, coverage by scope
  (plan, window or last result), exports, FPQL over requirements, import from and state sync with issue
  trackers, and a coverage dashboard widget. See [Requirements](guide/requirements.md).
- **More import and export.** Shared steps, parameters and requirements travel in NDJSON v2 and are imported from
  TestRail, Qase and TestOps with bounded memory and resumable runs. See
  [Importing test cases](guide/importing-test-cases.md).
- **MCP tools.** Tools for queries, shared steps, the review queue and plan dispatches, and for requirements,
  coverage and parameters. AI drafts and proposals never vote, approve, confirm links or start CI, and are
  capped per creator. See [MCP and GitHub Copilot](guide/mcp-copilot.md).

### FastProof Analysis

Turned on with `FASTPROOF_ANALYSIS=on` (Helm `analysis.enabled`); see [Analysis](guide/analysis.md).

- **Triage hints.** Suggestions from decisions people made on similar failures, with reasons and confidence
  bands. Auto-apply is off by default; every change is journaled and a batch can be undone.
- **Unique errors.** Errors tracked per branch through new, active, resolved and regressed, with aliases, issue
  resolution, regression notifications and error pages. See [Unique errors](guide/unique-errors.md).
- **Gates analytics.** Gate metrics for new errors, items to investigate and totals, gate history with flips and
  time to green, and simulation of a draft gate on stored launches. See [Quality gates](guide/quality-gates.md).
- **Log patterns.** Rules match launch logs after the launch, with pattern marks and excerpts, retroactive
  apply and a dashboard widget. See [Rules and triage](guide/rules-and-triage.md).
- **Analytics on ClickHouse.** An optional analysis level mirrors triage data to ClickHouse for analytics,
  portfolio views and daily rollups; PostgreSQL answers when it is off. See [Analytics](guide/analytics.md).
- **Flaky detection.** Flaky tests come with likely causes (timing, environment, order, retries,
  infrastructure, time of day), evidence and suggested actions. See [Flaky causes](guide/flaky-causes.md).
- **Signals.** Grids, CI, Kubernetes and FastMock can push signals that are matched to results by trace id and
  used in rules. With FastMock newer than 0.1.0-dev15, FastProof looks a trace up with one exact `traceId`
  query and turns the faults and delays FastMock injected on purpose into the `injected_fault` signal (older
  FastMock versions are read by journal pages or time window, without faults). See [Signals](guide/signals.md)
  and [Concepts](guide/concepts.md).
- **MCP tools.** Suggestions, unique errors, log search, triage history, undo, gate simulation, flaky causes
  and failure analytics. Content from tests, and FastMock interactions, are marked as untrusted in the output.

### Security and hardening

- Uploads, streamed results, the ReportPortal endpoint and history imports can no longer name the manual
  identity of a case (`testCaseId = "fastproof:manual:<case id>"`, or its hash in a history file): such a
  result gets an identity of its own instead of sharing the result row of a manual item or iteration. See
  [Concepts](guide/concepts.md#test-identity).
- Imports never create a shared step or requirement of the file twice after a crash, a deploy or a lost
  lease: each record is created in the transaction that records which line of which job made it.
- A `code` requirement link in an NDJSON file stays `code` only when the file is a recorded export of the same
  project (new header fields `projectId` and `exportId`); otherwise it is imported as an `import` link, which
  the code sync leaves alone. Exports written by earlier versions import their `code` links as `import`.
- Exports of projects with more than 64 MiB of shared steps work: NDJSON writes the shared steps in pages, and
  the CSV reads only those each page of cases references (no more `409 limit_reached`).
- A long coverage export renews its job's lease after every 500 requirements, so another replica never runs
  it again. The requirements guide says to sign off with a plan, launches or window scope, not the default.
- The `maxCases` limit holds under parallel creates: near the limit, case numbers are taken inside the create
  transaction.
- `fastproof bench`, `bench tm` and `bench analysis` need `--url` on the command line (`FASTPROOF_URL` only
  with `--yes`) and refuse a server with more than one running replica, or whose replicas the token may not
  read, unless `--allow-multi-replica`. Scripts that ran a bench with only `FASTPROOF_URL` set must add
  `--url` or `--yes`.
- **Egress allow-lists per feature.** `FASTPROOF_EGRESS_ALLOW_VCS`, `_TRACKERS`, `_CI`, `_NOTIFICATIONS`,
  `_IMPORTS` and `_FASTMOCK` (Helm `integrations.egressAllowByFeature`) give merge request comments, issue
  trackers, CI starts, notifications, the TestOps import and FastMock their own lists, so a host allowed for one
  feature is not reachable through another. A feature without its own list keeps using
  `FASTPROOF_EGRESS_ALLOW`; `none` turns a feature's outbound calls off. The addresses a name resolves to are
  checked against the feature's list when the connection is made, and a redirect to another host reaches only
  public addresses. See [Egress per feature](operations/configuration.md#egress-per-feature).
  - Errors of denied calls and of secret bindings no longer name the host or origin; the server log does.
  - `vcs.url` and `fastmock.url` take no user info, query or fragment, webhook and Slack targets no user info or
    fragment.
  - Notifications do not follow redirects from https to http.
  - A notification or merge request update ends within 90 seconds, below its lease, so another replica never sends
    it a second time while it runs.
- **Tokens.** `FASTPROOF_TOKEN_MAX_DAYS` (default `365`, 1 to 3650) caps the lifetime of a managed token.
- **VCS token binding.** The VCS token stays with its provider, URL and repository: pointing it at another one
  needs the secret written again within the 60 minutes before the settings are saved, as for tracker tokens.
- **Muting needs `results:mute`.** Ignoring an error, folding it into another one and keeping the mutes of a closed
  tracker issue need `results:mute` as well as `results:triage`; the `agent` role has no `results:mute`.
- **MCP.** The read tools for launches, results, logs, history and defect types mark their answers as untrusted
  content, like the analysis, test management and FastMock tools; reading the FastMock journal takes a
  heavy-query slot.
- **Reporters and files.** Range reads of attachments take a stream slot and the stall timeout like full downloads,
  stored file names keep no invisible or direction-changing characters, and scenario imports from TestOps
  are bounded. The sign-in return path must stay on the same site, and the server sends
  `Strict-Transport-Security` when it is reached over https.
- **Releases and CI.** Release images carry a build provenance attestation and an SBOM and are signed with
  cosign (keyless, GitHub OIDC); the release build runs in a protected environment.
  CI scans the built image with trivy, checks dependencies (`cargo deny`, `cargo audit`), scans the full history for secrets and smoke-runs fuzz
  targets for the importers, the ReportPortal multipart endpoint, FPQL and Markdown.

### Fixes and speed

- The requirements coverage tree starts collapsed again whenever you change the scope; before, top-level rows
  stayed expanded while deeper ones collapsed.
- Ingest, merges, gates and Analysis no longer block each other: gates and Analysis read only finished
  launches from the outbox, and code sync no longer waits for ingest.
- The `/rp` endpoint and the reporters send a result batch already on the wire before a short run ends.
- A passing rerun wins whatever the order of its result lines, and the CLI prints per-result statuses when the
  counts of a reporter and the server differ.

### Upgrading

Back up the database first and follow [Upgrading](operations/upgrading.md#020-rc1-reportportal-test-management-and-fastproof-analysis).
The migrations run while the previous version keeps serving. New data formats (shared steps, parameters,
requirements, log rules and the new gate metrics) are accepted only once every replica runs this release;
until then those writes answer `409 upgrade_in_progress`. Do not roll back after the gates have opened. Upgrade
to this release from 0.2.0-dev2, not from an older one. Migration `0800` (it drops `launches.log_bytes`) was
already part of 0.2.0-dev2. Check scripts for `fastproof gate` without `--wait`, benches without `--url`, and
managed tokens created for longer than `FASTPROOF_TOKEN_MAX_DAYS`.

## 0.2.0-dev2

Published as `docker.io/franshub/fastproof:0.2.0-dev2` for `linux/amd64` and `linux/arm64`; Helm chart
`fastproof` 0.2.0. This is a development release. Read [Upgrading](operations/upgrading.md#020-dev2-faster-first-view-of-large-launches-merge-isolation)
before you upgrade: the release adds migrations, a background index job and drops a column that only releases
before 0.2.0-dev1 still write.

### Reports and launches

- **Import from ReportPortal.** `fastproof rp import` reads launches from a ReportPortal server through its API
  (read-only; the API key comes from `RP_API_KEY` or a file) and replays them into a FastProof project with their
  original ids and times, so the imported history and new reports from the same agents form one series per test.
  By default it takes the last 90 days, log lines at WARN and above and attachments of failed tests up to 64 MiB;
  `--dry-run` counts what would be imported, and an interrupted import continues from its state file. See
  [Migrating from ReportPortal](guide/migrating-from-reportportal.md).
- **Allure history import.** Bring the history of Allure 2 reports and Allure 3 history files in as past launches
  joined to the same tests, from the command line (`fastproof import allure-history`), the API or the **History
  import** tab of the project settings. It needs the `settings:write` permission. See
  [Importing Allure history](guide/importing-allure-history.md).
- **Faster Suites tree on large launches.** The tree of a finished launch is built ahead in the background and the
  tests of a suite are read through a new index, so the first view of a launch with hundreds of thousands of
  results opens quickly.
- **Merging does not hold up other projects.** A merge, a manual run or a launch deletion in one project no longer
  waits for a merge running in another one.
- **Long names, messages and ids are stored.** A test with a very long name, failure message or writer id used to
  fail its request with `500`; it is stored now. Names sent to the API are cut to 4 KiB with a warning, and the
  identity of a test, and so its history, stays the same.

### Dashboards and integrations

- **Three new dashboard widgets:** cumulative trend, unique bugs and activity stream. See
  [Dashboards](guide/dashboards.md#widgets).
- **Issue tracker status in batches.** FastProof reads the status of many linked issues in one call where the
  tracker allows it, which keeps large projects under the trackers' rate limits. See
  [Issue trackers](guide/issue-trackers.md).

### Reporters

- **Vitest, Jest and Cypress.** New reporters next to Playwright and pytest, with live results and logs; build them from the repository until their packages are published. See
  [Reporters](guide/reporters.md).

### Upgrading

Back up the database first and follow [Upgrading](operations/upgrading.md). Migrations `0800` and `0810` to `0820`
run while the previous version keeps serving; the new indexes are built in the background by the `analysis.indexes`
job, which runs every 10 minutes, so the full speed-up of large launches comes once it has built them. Upgrade
to this release from 0.2.0-dev1, not from an older one: it drops the column `launches.log_bytes`.

## 0.2.0-dev1

Published as `docker.io/franshub/fastproof:0.2.0-dev1` for `linux/amd64` and `linux/arm64`; Helm chart
`fastproof` 0.2.0. This is a development release. Read [Upgrading](operations/upgrading.md)
before you upgrade: the release adds migrations and new defaults.

### Reports and launches

- **Video with steps on the timeline.** Attachments are served with byte ranges and signed media URLs, videos get
  seekable copies in the background, and each step marks the seek bar of the player. See
  [Concepts](guide/concepts.md).
- **Launch explorer.** Large launches open fast: the tree is counted in the database and finished launches keep
  their aggregates. See [Launch explorer](guide/launch-explorer.md).
- **Export.** A launch exports as a self-contained HTML report, a PDF or an Excel workbook, with the filters of the
  launch page applied. See [Exporting a launch](guide/launch-export.md).
- **Merging launches.** Merge launches into a new one or into one of them, with undo. See
  [Merging launches](guide/merging-launches.md).
- **Direct uploads.** CLI and reporters send screenshots, videos and traces straight to S3 through pre-signed URLs;
  the server verifies every object before it becomes an attachment. See [Direct uploads](guide/direct-uploads.md).
- **Allure adapter enhancers.** Keep your Allure adapter and get live results, live steps, every retry as an
  attempt and secret masking. See [Reporters](guide/reporters.md#allure-adapter-enhancers).

### Triage and integrations

- **Rerun in CI.** Rerun failed or selected tests of a launch through your CI with a test plan. See
  [Rerun from a launch](guide/rerun.md).
- **Dashboards.** Any number of dashboards per project made of widgets over launch counters, series, flaky
  statistics and failure fingerprints. See [Dashboards](guide/dashboards.md).
- **Issue trackers.** Create, link and read back issues in Jira, GitLab, GitHub and Azure DevOps. See
  [Issue trackers](guide/issue-trackers.md).

### Test management

- Hardening of test management: a new `agent` role for AI agents, a separate `results:mute` permission, limits on
  operations that multiply writes, and optional pruning of case versions.

### Performance

- **Kafka throughput.** Writers store a launch's results and logs in parallel on every partition with far fewer
  statements and locks. See [Scaling](operations/scaling.md#kafka-writer).

### Upgrading

Back up the database first and follow [Upgrading](operations/upgrading.md). Migrations are additive and run while
the previous version keeps serving.
