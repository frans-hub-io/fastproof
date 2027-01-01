# Upgrading

Upgrade one minor version at a time. Migrations are additive and run while the old version keeps serving, so a
rolling update needs no downtime; see [Migrations and upgrades](helm.md#migrations-and-upgrades) for how the
Helm chart runs them. Take a database backup before every upgrade: downgrades are not supported once a newer
version has migrated the schema.

This page lists what needs attention per release.

## 0.2.4: trace viewer on its own address, trusted launches

0.2.4 is a security release; upgrade from 0.2.3 by replacing the image (or the chart's `image.tag`). Migration `1201`
signs everybody out once; `1202` notes which projects have launches of tokens with `cases:sync`; `0012` of the shared
platform tables adds an empty table for user names and their identities. They change no other data.

**Trace viewer and browsers**

- **The trace viewer moved.** Playwright traces are not shown under the address of FastProof any more, to isolate
  what they contain from the application. After the upgrade the UI offers the download of a trace and the command
  `npx playwright show-trace <file>`. To keep opening traces in the browser, give the viewer a host name of its own:
  1. Choose a second host name, for example `fastproof-traces.example.net`, with DNS and a certificate, routed
     to the same service with its `Host` header unchanged. Take another domain than that of FastProof if you can.
  2. Set `FASTPROOF_TRACE_VIEWER_URL=https://fastproof-traces.example.net`; `FASTPROOF_PUBLIC_URL` must be set too. In
     the Helm chart set `traceViewer.url`: the chart adds the host to its HTTPRoute or Ingress, and you add it to the
     listener or `ingress.tls`.

  See [Trace viewer](security.md#trace-viewer). Links to `/trace/` answer a page that says so.
- **Load the new UI first.** A browser that opened traces with an older release keeps a part of the old viewer until it
  has loaded the new UI once. The sign-out alone does not remove it. Tell everybody who uses FastProof:
  1. After the upgrade close all FastProof tabs.
  2. Open FastProof by typing its address or from a bookmark of its start page, and sign in. Do this before you follow any
     link to `/trace/`, for example in a chat or a ticket.
  3. If that is not certain, clear the site data of the FastProof address in the browser settings.

  The first page and the first sign-in also ask the browser to delete what FastProof stored in it. This happens once per browser
  and resets the color scheme and the table settings; a tab that was signed in with an API token needs the token again.

  When results come from pipelines you do not trust, give FastProof a new host name instead (`FASTPROOF_PUBLIC_URL`, the
  redirect address at the OIDC provider, the addresses in CI) and do not serve the UI under the old one. Then nothing in the
  browsers has to be removed.
- **Everybody signs in again.** The migration ends all browser sessions. API tokens are not affected: look through the ones
  created lately (**Settings → API tokens**, `token.create` in the audit log), and revoke those nobody knows.
- **Replace all replicas.** Finish the rolling update soon: replicas of 0.2.3 still serve the old viewer. Delete
  copies of `/trace/` in a cache or CDN in front of FastProof. A sign-in that begins on a new replica and comes back to an
  old one has to start again.
- **Media URLs** issued by 0.2.3 stop working with the upgrade, and replicas of 0.2.3 do not know the new ones. Reload a page whose
  video or trace does not load.

**Pipelines and tokens**

- **One pipeline, one kind of token.** A launch that a token with `cases:sync` (for example the `uploader` role) started
  takes results, uploads, attachments, log lines, changes, joins by `externalId` and the finish only from tokens with that
  permission; others get `409` with the code `launch_trusted`. Parallel jobs with the same token, or with tokens of the same
  role, work as before. If jobs of one pipeline use tokens with and without `cases:sync` for one launch, give them the same
  role: when the job without it starts first, the others get a launch of their own.
- **Comparisons and commit statuses.** In a project that had a launch of a token with `cases:sync`, launches of tokens without it
  are no longer the baseline of trusted launches and of gate rules, and set no commit status on protected branches. Projects
  whose tokens all lack the permission work as before. If a protected branch reports with both kinds of tokens, or only with
  a token without the permission, give its pipeline a token with `cases:sync`. The `vcs` token must be able to read the
  repository (GitHub: **Contents** read); otherwise launches of tokens without `cases:sync` get no commit status. See
  [Pipelines of merge requests](security.md#pipelines-of-merge-requests).
- **Finished launches.** Attachments, direct uploads, log lines and `PATCH` of a finished launch need the caller that created it
  or `cases:sync` (`PATCH` also takes `results:triage`), else `409 launch_finished`. All built-in roles that write have
  `cases:sync` and see no change. A pipeline that writes with two tokens of a custom role without it finishes the launch
  last. See [Finished launches](../reference/api.md#finished-launches).
- **Replaced tokens.** The creator of a launch is the token, not its name: after a token is replaced, late writes to its
  finished launches and a ReportPortal rerun of them need `cases:sync` or a new launch.
- **Times ahead of the server.** A result that starts more than five minutes in the future is stored with the time it arrived.
- **Direct uploads over http.** The CLI uses an `http://` upload URL only when `FASTPROOF_URL` is http too. With an https
  server and an http store it sends the files in the archive; give the store an https address to upload directly.
- **Way back.** `FASTPROOF_LAUNCH_TRUST=off` (`server.launchTrust: "off"`) restores the behaviour of 0.2.3 for
  running launches, comparisons and commit statuses; the rules of finished launches stay. Use it only while you change the
  tokens.
- **Reporters.** Update the packages to 0.1.1; with `@franshub/fastproof-vitest` update `@franshub/fastproof-playwright`. A run
  sends only sessions that the same user saved for the same server and project with the same token. Send what an older
  reporter saved with its `flush` command ([Offline spool](../guide/reporters.md#offline-spool)). Jobs that run as different
  users need a `FASTPROOF_SPOOL_DIR` each, and one that is a link must name the real directory.

**Single sign-on**

- **One identity for each user name.** People are recorded at their first sign-in after the upgrade, by the `sub` of the
  provider; another identity with the same name is refused. This also counts for bearer JWTs: workloads that share one value
  of `FASTPROOF_OIDC_USERNAME_CLAIM` need a name each, or API tokens.
  - For a provider that gives one person another `sub` per client set `FASTPROOF_OIDC_PAIRWISE_SUBJECTS=true`
    (`oidc.pairwiseSubjects`).
  - For a provider without a stable `sub` set `FASTPROOF_OIDC_BIND_IDENTITY=false` (`oidc.bindIdentity`).
  - When an account was created again, release its name with `DELETE /api/v1/admin/users/{name}/identity` or
    `fastproof release-user <name>`. See [User names belong to one identity](security.md#user-names-belong-to-one-identity).
- **Proxies.** Set `FASTPROOF_TRUSTED_PROXIES` (`server.trustedProxies`) to the addresses of the proxy in front, and only to
  these, so that each client has its own line at [sign-in](configuration.md#sign-in).

**Integrations and Helm**

- **Webhook signing keys.** Scripts that write a secret with the purpose `webhook` must send `origin`, unless the value is a
  URL or the saved settings already use the secret for one origin. Stored secrets keep working.
- **Metrics with `LoadBalancer` or `NodePort`.** The main Service then has only the port `http`. The ServiceMonitor of the chart
  follows by itself; change a scrape configuration of your own to the Service `<release>-fastproof-ops`.

## 0.2.3: new look of the web UI

0.2.3 adds no migrations and changes no settings: upgrade by replacing the image (or the chart's `image.tag`), from 0.2.2.

## 0.2.2: public API description, plain logs, MCP fixes

0.2.2 adds no migrations: upgrade by replacing the image (or the chart's `image.tag`), from 0.2.1.

- **API description without a token.** `GET /api/openapi.json` and the Swagger UI at `/api/docs` answer without
  a token. A gateway rule that required a token for them can go.
- **Text logs.** With `FASTPROOF_LOG_FORMAT=text` and stdout that is not a terminal, lines carry no colour codes.
  Set `NO_COLOR` yourself only to turn colours off on a terminal.
- **Upload counts.** The upload API adds `counts.attachmentRefs`; `counts.attachments` still counts unique
  attachments. Clients that read the counts need no change.

## 0.2.1: OpenAPI document matches the wire

0.2.1 adds no migrations and changes no server behaviour: upgrade by replacing the image (or the chart's
`image.tag`), from 0.2.0 or from a 0.2.0 release candidate (apply the sections of the releases in between).
What changes is `openapi.json`, which now describes the bodies the server really accepts.

- **Generated clients.** Regenerate them from the new document. The generated types change for the raw file
  bodies (uploads and attachments: a binary body instead of an array of integers), for the multipart bodies of
  imports, import previews and history imports (objects with named parts), for the results body (one result or
  an array) and for the request bodies of cases, shared steps and case fields (`CaseBodyWrite`,
  `CaseStepWrite`, `CaseLinkWrite`, `FieldOptionWrite`: the fields the server fills in are optional). Names
  of operations (`operationId`) and response types are unchanged, so code that only reads does not change.
- **Gateways and WAFs.** Reload the document in the gateway or WAF that validates requests against
  `openapi.json`; with the 0.2.0 document, binary and multipart uploads, NDJSON bodies, `GET /api/v1/me`
  without a token and the ReportPortal endpoints under `/rp/api/` were reported as violations.
- **Nothing to do** for the CLI, the reporters and the UI: they talk to the server as before.

## 0.2.0: first stable release

0.2.0 adds no migrations and no steps to 0.2.0-rc.2: upgrade by replacing the image (or the chart's
`image.tag`). From 0.2.0-rc.1, apply the [0.2.0-rc.2 section](#020-rc2-writer-aware-gates-and-pytest-error-messages).
From 0.2.0-dev2, apply the [0.2.0-rc.1](#020-rc1-reportportal-test-management-and-fastproof-analysis) and
0.2.0-rc.2 sections both: their migrations run in order when the new version starts.

## 0.2.0-rc.2: writer-aware gates and pytest error messages

This is a release candidate of 0.2.0. It adds migrations `0802`, `1020` and `1200`. All are additive and run while
the previous version keeps serving. Upgrade from 0.2.0-rc.1; from 0.2.0-dev2 apply this section and the
[0.2.0-rc.1 section](#020-rc1-reportportal-test-management-and-fastproof-analysis) both: the
migrations of both run in order when the new version starts.

### Replicas, analysis and the bench

- **Migration `1020`.** Adds `replica_levels.roles` (the roles each replica runs, shown by
  `GET /api/v1/admin/replicas`). Additive: replicas of the previous version keep writing their rows without it,
  and they show an empty list until they are replaced.
- **Unique errors of ReportPortal pytest results split once.** The error message of results from the
  ReportPortal pytest agent (and of other agents that log a Python traceback as the ERROR line) is now the
  exception line instead of the first line of the traceback, and the fingerprint follows the message. Results
  stored before the upgrade keep their message and fingerprint; new results get new ones. So after the upgrade:
  - errors that used to share a fingerprint because their tracebacks started with the same code line (for
    example every failing `@pytest.fixture`, or every plain `Traceback (most recent call last):`) become separate
    unique errors, which is the point of the change;
  - each such error appears once as `new` in the first launch after the upgrade, while its old unique error
    stops occurring and becomes `resolved` after `analysis.resolveAfterLaunches` launches. A gate rule on
    `newErrors` counts them until the baseline branch has run once on this version: run the baseline branch
    first, or expect one failing gate per branch. To keep the history in one place, merge the new error into
    the old one on the error page (**Merge into another error**, or `PATCH /errors/{fingerprint}` with
    `aliasOf`);
  - triage suggestions learned from the old messages match the new ones less well until people triage them
    again.
  Results of the Java, JavaScript and Robot Framework agents and of every other format are not affected.
- **Analysis order.** Launches that finish after the upgrade are analysed before the backfill of the newest 20
  launches per project that turning analysis on queues. The backfill itself now runs round-robin over projects.
  Nothing to do.
- **Turning analysis on adds a pod.** With `roles.split: true`, `analysis.enabled: true` adds the
  `<release>-fastproof-analysis` Deployment, whose pods count in the chart's PostgreSQL connection check. With
  the bundled PostgreSQL (`max_connections` 120) and a large `database.maxConnections` the chart may then refuse
  to render: lower `database.maxConnections` (for example from 16 to 15 with 7 pods), or raise
  `max_connections` together with the memory limit, before the upgrade.
- **Bench guard.** `fastproof bench`, `bench tm` and `bench analysis` now count only the replicas that serve the
  API, so `--allow-multi-replica` is no longer needed for an installation with `roles.split` and one API
  replica. `bench tm --heavy-parallel` (default 4) bounds the plan coverage requests sent at once; set it to the
  server's `FASTPROOF_HEAVY_QUERIES_PER_CALLER` if you changed that.

### Kafka-mode gates wait for the writers

- **New field `Launch.writerPending`.** It counts the partitions that still hold accepted results the writers
  have not stored, next to `rpSettling` for the results of ReportPortal agents. A client that waits for a launch
  to settle should treat both as pending until they are 0; `fastproof gate --wait` and `launch finish` already do.
- **Migration `0802`.** Adds the table `kafka_result_marks` (where the results of a launch were produced in Kafka
  mode, one row per launch and partition, pruned a day after the last produce by the `outbox.prune` job). It is
  additive and empty after the upgrade. Replicas of the previous version do not write it, so results they accept
  during the rollout are not waited for; finish launches after the rollout to get the wait.
- **Gates wait for the writers.** In Kafka mode a finished launch stays `pending` until the writers stored every
  result accepted for it, at most `FASTPROOF_KAFKA_WRITER_WAIT_SECONDS` (default 300) after the last one. See
  [quality gates](../guide/quality-gates.md#when-gates-are-evaluated). `fastproof gate` without `--wait` can
  exit `2` in that window.
- **Stale consumer offsets.** At the first start a consumer whose stored offset is not in the log (left from
  a broker whose data was reset) logs the reset once more and stores the new position; later starts no longer
  reset.

### Test management at 200,000 cases

- **Migration `1200_perf_index_cases_parameters`.** It builds the partial index `cases_parameters` on
  `cases (project_id, id)` for the cases whose body holds parameters, with `CREATE INDEX CONCURRENTLY` in its own
  migration, so writes go on while it runs and the previous version keeps serving. The build reads every case
  once (also the stored bodies), so on a database with hundreds of thousands of cases it takes seconds to a
  minute; the index itself holds only the parameterized cases and stays small. An interrupted build leaves an
  invalid index that the `analysis.indexes` job rebuilds. Until the index exists, FPQL queries with
  `hasParameters` work as before, only slower.
- Nothing else needs attention: the other changes of this release are in how queries are written.

## 0.2.0-rc.1: ReportPortal, test management and FastProof Analysis

This is a release candidate of 0.2.0. Upgrading to a later release candidate from 0.2.0-dev2: apply this section and
the ones above it. It adds migrations `0830`, `0900` to `0912`, `0920` and `1000` to `1012`. All are
additive and run while the previous version keeps serving; the indexes on existing tables are built concurrently in
their own migrations or in the background by the `analysis.indexes` job. Upgrade from 0.2.0-dev2, one version at a
time (0.2.0-dev3 was not released); to go on to a later release candidate, apply the sections above it too. The changes that need attention each have a section below: the ReportPortal
endpoint, the test management gate and review, shared steps, parameters and requirements, import provenance and
bench guards, FastProof Analysis, egress lists per feature, and the hardening of tokens, settings and the CLI.
Two replica gates (test management and analysis) hold new data formats back with `409 upgrade_in_progress` until
every replica runs this version.

### ReportPortal endpoint

- **Migration `0830`.** Adds the tables the `/rp` endpoint uses to map ReportPortal ids to results. The endpoint is
  on by default; set `FASTPROOF_RP_ENABLED=false` (Helm `server.rp.enabled: false`) if you do not want it
  reachable. See [Migrating from ReportPortal](../guide/migrating-from-reportportal.md).
- **Finishing launches.** Finishing a launch through the native API or the CLI now also finishes the
  ReportPortal launches that joined it; finish launches started with `fastproof launch start` this way.
- **Results of joined agents settle after the finish.** The finish is immediate, but the results of agents that
  reported into the launch (held ones, failed ones waiting for their error text, open tests) are written after
  it, and the launch shows them in the new `rpSettling` field. Until they are written the quality gate stays
  `pending`, the stored verdict, notifications, merge request comments and commit statuses wait, and merges
  answer `409 launch_busy`. The wait is bounded by `FASTPROOF_RP_FINISH_GRACE_SECONDS` (default `120`),
  `FASTPROOF_RP_ERROR_WAIT_MS` (default `30000`) and `FASTPROOF_RP_SETTLE_MS` (default `2000`): at most the grace
  plus the error wait plus the settle time plus 60 seconds after the agent's last call, and 30 minutes after the
  finish however active the agent stays. Lower them only if your agents are quiet sooner.
- **`fastproof gate` without `--wait` may exit `2`.** Right after the finish of a launch with joined agents the gate
  is `pending`. Always pass `--wait` (the CI recipes do); a script that read the first answer as final must wait.
  `fastproof launch finish` and `upload --finish` wait for the agents within their `--timeout`.
- **Kafka mode.** A joined agent's launch is settled only after the writer stored its results; consumers of the
  `events` topic still get `launch.finished` at the finish, so use the gate, a webhook or `rpSettling` to know
  when the results are complete.
- **Open tests are closed once.** On the first `rp.maintain` run after the upgrade, ReportPortal launches settled
  in the last day that still have an open test are opened again and closed as interrupted: the open test is
  written as `broken`, so the counts of those launches change once. Their stored gate verdict stays as it was.
- **Only writers can join a finished launch.** Through `/rp`, a finished launch accepts agents of its creator or of
  a token with `cases:sync`; others get `409`.

### Import provenance and bench guards

- **Migration `0920`.** Two small tables: `tm_import_records` (which line of which import job created a shared
  step or requirement) and `tm_exports` (the case exports of a project). Additive; old replicas ignore them.
  While old replicas still run, an import job they take over is protected against duplicates only from the
  moment a new replica runs it, and an NDJSON export they write has no `exportId`, so its `code` requirement
  links import as `import` links.
- **Benches.** `fastproof bench`, `bench tm` and `bench analysis` need `--url` on the command line (or `--yes`
  to use `FASTPROOF_URL`) and refuse servers with more than one running replica unless
  `--allow-multi-replica`. Update scripts and Jobs that run them.

### FastProof Analysis foundation

- **Migrations `1000` to `1012`.** New tables for the triage journal, memory, suggestions, unique errors,
  signals, flaky hints, log patterns and the analysis queue; new columns of `failure_fingerprints`
  (`state` defaults to `active` for existing errors) and `replica_levels.analysis_level`. Four indexes on
  existing tables are built concurrently in their own migrations (`1004`, `1005`, `1008`, `1012`). The index of
  attempts by trace id and the trigram index of the triage memory are built in the background by the
  `analysis.indexes` job, like the result indexes.
- **Gates and Analysis no longer fall behind ingest.** Their consumers of finished launches read up to 500
  outbox rows every 2 seconds, and used to count every event (results, log chunks) in them: a launch with
  thousands of results delayed the gates and the analysis of launches finished after it by minutes. They now
  read only `launch.finished` events, through the partial index of migration `1012`, so a finished launch is
  queued at the next round whatever else is in the outbox. Replicas of the previous version keep the old read
  during the rolling update; both share the consumer position safely.
- **The triage journal starts at the upgrade.** From this version on, every change of a defect or mute is
  recorded with its path (REST, MCP, ReportPortal, a rule at ingest, a retroactive rule, suggestions, undo), so
  `POST /api/v1/projects/{key}/triage/undo` can take a batch back. Triage made before the upgrade has no
  journal rows and cannot be undone. The default defect of failures ("to investigate") is not journaled.
- **A second replica gate for analysis formats.** Log rules (`match.log`, `match.signals`, `action.pattern`),
  gate rules with `newErrors`, `toInvestigate` or `total`, the `errorRegressed` notification event, turning on
  `analysis.autoApply` and the new task kinds are written only once every running replica is on this version:
  until then they answer `409 upgrade_in_progress` with `details.area: "analysis"`. The rule is the one of the
  test management gate, on the analysis level: no replica of an older version seen within 2 minutes, and
  `FASTPROOF_ANALYSIS_GATE_SETTLE_SECONDS` (default `600`) passed since migration `1011`.
  `FASTPROOF_ANALYSIS_GATE=open` skips the wait (single replica), `closed` holds the formats back.
  `GET /api/v1/admin/replicas` shows the analysis level of every replica and the state of this gate under
  `analysis`.
- **Stored rules this version cannot read are no longer applied.** A rule whose stored conditions or action do
  not parse is now left out at ingest (it used to match every failed result) and is listed with
  `phase: "afterLaunch"` and a note. The standard `analysis.tasks` job runs only retroactive rule tasks.
- **`FASTPROOF_ROLES=all` now includes `analysis`.** The role stays idle until `FASTPROOF_ANALYSIS=on`; nothing
  changes for installations that leave it off. With it on, the newest 20 finished launches of each project are
  analysed once after the upgrade. In the Helm chart, `analysis.enabled: true` turns it on; with
  `roles.split: true` the role runs as its own Deployment.

### Shared steps, parameters, requirements and review

Everything in the section below ("test management gate and review") applies too. What else changes:

- **Migrations `0900` to `0911`.** New tables for shared steps (with versions, usages and external keys), review
  votes, parameterized run items (`run_iterations`, `run_iteration_step_results`), requirements and their links,
  saved queries, plan dispatches and `replica_levels`; new columns of `cases` (workflow state, approved version,
  review state, last result), `projects`, `test_plans`, `run_items` and `run_item_executions`. The three indexes
  on `cases` (review queue, last status, state) are built concurrently, each in its own migration (`0902`,
  `0904`, `0905`); on a project of 200 000 cases they take seconds to a minute and do not block writes. Migration
  `0910` replaces the check constraint on the kinds of `tm_jobs` in a short transaction (`lock_timeout` 5 s) and
  `0911` creates the table the replica gate reads. All of them are additive: the previous version keeps serving
  while they run.
- **Background jobs of new kinds.** Backfills and imports of this release are `tm_jobs` of new kinds
  (`last_status`, `shared_inline`, `workflow_remap`, `requirements`, `coverage_export`), so a replica of the
  previous version never claims one and runs it wrongly. The `last_status` job per project starts when the gate
  first opens and may take minutes for a project of hundreds of thousands of cases; case lists, the query
  language attribute `lastStatus` and the default scope of the coverage page read the filled columns, so cases
  that did not run since the upgrade show no last result until it is done.
- **Gated writes.** While a replica of the previous version runs (or less than `FASTPROOF_TM_GATE_SETTLE_SECONDS`
  have passed since migration `0911`), these answer `409 upgrade_in_progress`: a case or shared step with a
  `shared` step, case parameters, settings `caseSync.requirementLinkTypes` other than the default,
  `rerun.variables`, `rerun.refs`, a `caseReviewRequested` notification, a dashboard with a
  `requirement-coverage` widget, an NDJSON v2 import and a case export job with a query. Plain cases, runs and
  uploads are not held back.
- **Do not roll back after the gate opens.** Once data in the new formats exists (shared steps in cases, parameters,
  requirement links in dashboards, the new settings), a replica of the previous version fails to read it: a case
  with a `shared` step or `parameters` answers `500`, and an integration document with a new notification event
  stops loading. Roll back only before the gate has opened, or restore the database backup.
- **Parameterized cases run as iterations.** A case with parameters becomes one run item with one iteration per
  enabled row; a launch is refused with `409 limit_reached` (`maxRunIterations`, default 50 000) before anything
  is written when its iterations would pass the limit. Each iteration projects one result on the same series an
  automated test with those `@Parameter`s has, so history and flaky detection treat both alike.
- **Requirements.** `REQ-n` requirements, links (manual, from code, AI proposals) and the coverage page need no
  switch. Links from code appear with the next trusted launch whose tests carry a label of a type listed in
  `caseSync.requirementLinkTypes`. The default coverage scope counts the last result of each case, debug
  and untrusted launches included; use a plan or a window scope for sign-off.
- **New MCP tools.** `list_requirements`, `requirement_coverage`, `propose_parameters`,
  `propose_requirement_links` and `draft_requirements_from_text`; `propose_case_update` accepts `parameters`
  (and no longer drops the parameters of a case when a proposal changes its steps). See
  [MCP and GitHub Copilot](../guide/mcp-copilot.md#requirements-parameters-and-agents). Agents keep making
  proposals and drafts only: they cannot confirm links, vote, transition, start CI or write iterations.
- **New limits.** `FASTPROOF_TM_MAX_SHARED_STEPS`, `_MAX_SHARED_REFS`, `_MAX_SHARED_STEP_STEPS`,
  `_MAX_SHARED_STEP_BYTES`, `_MAX_PARAMETER_COLUMNS`, `_MAX_PARAMETER_ROWS`, `_MAX_PARAMETER_VALUE_BYTES`,
  `_MAX_RUN_ITERATIONS`, `_MAX_REQUIREMENTS`, `_MAX_REQUIREMENT_DEPTH`, `_MAX_REQUIREMENT_CASES`,
  `_MAX_SAVED_QUERIES`, `_MAX_BULK_REVIEW`, and the fixed caps for AI proposals: see
  [Limits](limits.md#test-management). Defaults suit installations of the size `fastproof bench tm` measures
  (20 000 cases); raise them for larger ones and measure with `bench tm` first
  ([Scaling](scaling.md#test-management)).
- **Case import and export.** Exports of cases in NDJSON now carry shared steps, parameters and requirements
  (format v2); v1 files still import. The CSV export expands shared steps and parameters into text.

### Test management gate and review

- **New permission `cases:review`.** The `editor` role gains it. It allows approving test cases and shared steps
  and starting runs with unapproved versions.
- **New data formats wait for every replica.** Shared steps in cases, case parameters, rerun variables and refs,
  requirement link types, the `caseReviewRequested` notification event and other new formats are written only
  once every running replica is on this version, so that a replica of the previous version never reads data it
  cannot parse. Each replica records its level every 30 seconds. A write of a new format answers `409` with the
  code `upgrade_in_progress` while a replica of an older version was seen within the last 2 minutes, or less
  than `FASTPROOF_TM_GATE_SETTLE_SECONDS` (default `600`) have passed since the upgrade migration ran. Writes of
  the formats the previous version knows are not held back.
- **`FASTPROOF_TM_GATE`.** `auto` (the default) applies the rule above. `open` skips the wait, for installations
  with a single replica that do not want to wait. `closed` holds the new formats back until you change it.
- **Check the gate.** `GET /api/v1/admin/replicas` (needs the global permission `settings:write`) lists the
  replicas with their versions and levels, and says whether the gate is open.
- **Last results are filled in the background.** After the gate first opens, a `last_status` job per project
  fills the new last-result columns of cases. Until it has finished, case lists show no last result for cases
  that did not run since the upgrade.

### Egress lists per feature

- **Nothing to change to keep today's behaviour.** Features without their own list
  (`FASTPROOF_EGRESS_ALLOW_VCS`, `_TRACKERS`, `_CI`, `_NOTIFICATIONS`, `_IMPORTS`, `_FASTMOCK`; Helm
  `integrations.egressAllowByFeature`) keep using `FASTPROOF_EGRESS_ALLOW`. When you set a feature's list, it
  replaces the global one for that feature: copy every host the feature needs into it (for notifications, also
  the SMTP relay and the Telegram API host). `none` turns the feature's outbound calls off. See
  [Egress per feature](configuration.md#egress-per-feature).
- **Redirects.** A redirect followed by a webhook or Slack notification to another host reaches only public
  addresses, even when that host is listed exactly, and a redirect from https to http is not followed. Point such
  a notification at its final https URL.
- **Error texts.** Denied calls no longer name the host in delivery errors, tracker errors and API answers
  (`egress denied: the host is not in FASTPROOF_EGRESS_ALLOW_VCS`); the server log has it (`egress denied`).
  Secret binding errors no longer print the bound origin. Update alerts or scripts that matched the old texts.
- **Stricter URLs in project settings.** `vcs.url` and `fastmock.url` take no user info, query or fragment, and
  webhook and Slack `target` URLs no user info or fragment. Settings that use them are refused when saved and
  read; fix them before the upgrade (`GET /api/v1/projects/{key}/settings`), or the project's gates and
  notifications are skipped until they are saved again.
- **Delivery deadline.** One notification or merge request update may take at most 90 seconds in total; a slower
  one is retried with backoff.

### Tokens, settings and permissions

- **`FASTPROOF_TOKEN_MAX_DAYS`** (default `365`, 1 to 3650) caps the lifetime of a managed token. Creating a token
  with a longer `expiresInDays` answers `400`; tokens that already exist are not changed. Raise the value if your
  automation creates longer-lived tokens, or shorten those requests.
- **The VCS token stays with its repository.** Saving project settings that change `vcs.provider`, `vcs.url` or
  `vcs.repository` of a configured `tokenSecretRef` needs that secret written again within the 60 minutes before the
  save; otherwise the save is refused with `400` (`write the secret again`). Existing settings keep working as
  they are, and settings saved with the same provider, URL and repository need nothing. Scripts that move a
  project to another repository must write the secret first.
- **Muting errors needs `results:mute`.** `PATCH /errors/{fingerprint}` with `state: ignored` or an `aliasOf`, and
  keeping the mutes of a closed tracker issue (`POST /tracker-issues/{id}/dismiss`), need `results:mute` as well
  as `results:triage`. The `agent` role has no `results:mute`, so such calls from agents and their tokens answer
  `403`.
- **`Strict-Transport-Security`** is sent when the server is reached over https (`FASTPROOF_TLS_CERT_FILE`, or a
  `FASTPROOF_PUBLIC_URL` with `https`); browsers then keep to https for a year.
- **Range reads of attachments** take a stream slot and the stall timeout like full downloads. MCP read tools mark
  their answers as untrusted content, and reading the FastMock journal takes a heavy-query slot.
- **Reporters.** Update the reporters (Playwright, Vitest, Jest, Cypress, pytest, JUnit 5, TestNG, NUnit, xUnit):
  their `flush` checks the offline spool before sending it. No server change is needed.

## 0.2.0-dev2: faster first view of large launches, merge isolation

- **Index job every 10 minutes.** The scheduled job `analysis.indexes` (it built the fingerprint index every
  6 hours) now runs every 10 minutes and builds the new indexes below. It changes the table `results` itself
  only for a moment: the parent index is created `ON ONLY` once (skipped when it exists), and each partition
  index is attached; each of these waits at most half a second for the lock of `results` and runs at most
  3 seconds, and is tried again at the next run otherwise (`fastproof_index_swaps_deferred_total` counts
  postponed drops). The partition indexes are built with `CREATE INDEX CONCURRENTLY`, so writes go on. The
  job also rebuilds an index that an interrupted concurrent migration left invalid (such a migration counts as
  applied on its next try, but PostgreSQL never uses the invalid index); it does so only while no migration
  runs, and logs `rebuilt an index an interrupted migration left invalid`.
- **Suite index.** The Suites tree of a launch reads the tests it shows through a new index of `results`,
  `results_launch_suite` (the launch and a hash of the stored suite path), built by that job. On a large
  installation the first build takes a while; the index needs about 10 bytes of disk per result when many
  results share a suite (they share an entry), up to about 40 bytes when each result is a suite of its own.
  Until a partition has it, trees of launches in that partition are built as before. New partitions get the
  index when they are created. Storing results updates one more index (see
  [Scaling](scaling.md#launch-explorer) for what it costs).
- **Trees of finished launches built ahead.** The scheduled job `explorer.warm` (every 30 seconds) builds the
  unfiltered Suites tree of each launch of 2000 results or more that finished at least 30 seconds before, and
  of the target of each new merge, up to 20 trees and 20 seconds per run, so the first view of a large launch
  is read from the cache (metric `fastproof_explorer_trees_warmed_total`). A launch whose uploads are still
  being processed, or whose merge is still being analysed, waits up to an hour in a list and is built when it
  is done. A tree built ahead that nobody opens is removed after a day (other cached trees stay 7 days;
  migration `0819_perf_explorer_cache_warmed` adds the flag `explorer_cache.warmed`). The job starts with
  launches that finish after the upgrade; its position is kept in `analysis_state` (`explorer.warm`).
  Migration `0816_perf_index_launches_finished` builds the index it walks (`launches (finished_at, id)`,
  concurrently).
- **Long names and messages are stored.** A result whose full name was longer than about 2.7 KB of text
  that does not compress, or whose failure message held more words than a full-text vector takes (about
  1 MiB of short words), failed the whole request or upload with `500`: two indexes of `results` refused
  the row. Migration `0817_long_names_indexes` adds their replacements, `results_launch_name_key` (the
  launch and the first 600 characters of the full name) and `results_message_tsv` (the full-text vector of
  the first 64 Ki characters of the message). On a new installation they are built at once; on an existing
  one the migration only adds them to the parent table, and the `analysis.indexes` job builds them per
  partition, concurrently, then drops `results_launch_name` and `results_message_fts` (each drop gives up
  after half a second of waiting or 3 seconds in all and is tried again 10 minutes later). Until then long
  names still fail and pages of results by name are sorted in memory. Also:
  - results by name are ordered by their first 600 characters, then by the whole name, so pages of a
    launch keep using an index. Names that share, or nearly share, their first 600 characters may come in
    another order than before (with a linguistic collation, also names whose first 600 characters differ
    only in accents or case); paging stays complete and without repeats. Message search reads the first
    64 Ki characters of a message;
  - names sent to `POST .../results` are cut to `max_name_bytes` (4 KiB) like names in uploads, and the
    answer lists a warning per cut name (`warnings`). The identity of such a result is still computed from
    the whole name as sent, as earlier versions did, so two tests whose names differ only after 4 KiB stay
    two tests and a test keeps its history across the upgrade. Uploaded reports keep computing it from the
    cut name, as before;
  - a writer-side id longer than 256 bytes (Allure `uuid`) is stored as its SHA-256 in the attempt key.
    When an earlier version stored such an id whole (ids up to 64 KiB are looked up), uploading the report
    again still finds that attempt;
  - the unused index `test_cases_project_name` is dropped (migration `0818_long_names_drop_test_cases_name`,
    concurrently), and the unique index of folder names among siblings now holds a hash of the lowercased
    name, so folder names up to `FASTPROOF_TM_MAX_NAME_BYTES` (at most 4096) fit (it is rebuilt in the
    migration; `case_folders` is locked for writes meanwhile).
  - **Downgrade.** Once the job has dropped `results_launch_name`, an earlier version has no index for its
    pages of results by name and sorts them in memory (slower on large launches, still correct); no
    migration recreates it. Create it by hand if you go back for long
    (`create index results_launch_name on results (launch_id, full_name, id)`; this locks writes while it
    builds).
- **Merges of one project no longer hold up other projects.** A merge holds the rows of its launches for its
  first phase. Three background tasks used to wait for such a row while rows of other projects' launches were
  locked by them, so other projects' merges, manual runs and launch deletions timed out or waited too:
  - the gate queue (one statement over the finished launches of every project) now skips a launch whose row is
    held and queues its gate at a later round (migration `0815_isolation_gate_retries` adds the list
    `integration_cursors.pending`, `uuid[] not null default '{}'`; metric `fastproof_gates_deferred_total`).
    When more than 10 000 held launches wait, the rest stay in the outbox (the consumer's position stays
    before their events) and are queued later (`fastproof_gates_backlogged_total`);
  - the job `launches.merges` waits at most a second for held rows and leaves that merge for its next run
    (`fastproof_merge_job_busy_total{step}`), instead of five waits of 5 seconds. Second phases take turns of
    10 seconds, one merge per project before a second one of the same project, and each run starts with
    another project. A merge found busy on three runs in a row is waited for like a request (up to five
    waits of 5 seconds) on the next run, after the others (`fastproof_merge_job_escalations_total`);
  - mute expiry (`mutes.expire`) runs one project per transaction and leaves a project with held rows for the
    next minute (`fastproof_mute_expiry_busy_total`), without waiting for it again in the same run.

### Column `launches.log_bytes` dropped

| Migration | Does |
|---|---|
| `0800_kafka_drop_launch_log_bytes` | Drops `launches.log_bytes`, which the release with `0101`/`0102` stopped writing. It waits at most 5 seconds for the lock on `launches` and runs again at the next start |

Replicas of releases before `0101`/`0102` still write that column and fail on log requests once it is gone.
Upgrade to this release only from the release with `0101`/`0102`, after every replica runs it (the usual
one-version-at-a-time rule); rolling back from this release to that one is fine, to anything older is not.

## 0.2.0-dev1: big launches on every writer

A launch with many results used to go through one Kafka partition and one writer, and every
transaction storing results of a launch held the launch row to its end, so a single launch of 100,000
results was stored one batch after another; see [Kafka writer](scaling.md#kafka-writer). What changes:

- **Record keys.** The gateway and the upload workers key `ingest.results` records by launch and test
  (`<launch id>/<series key>`) and `ingest.logs` records by launch and result id, so a launch spreads over
  every partition. The attempts of one test, and the lines of one result, still share a partition and keep
  their order; results of different tests of a launch may now be stored in another order than they were
  sent. Records keyed by the launch id alone (previous versions, producers outside FastProof) are stored as
  before.
- **Launch counters by their change.** Storing results no longer recounts the whole launch each time: the
  counters and result times change by what the transaction changed, and the launch row is taken only for
  that last update. Writers lock result rows in id order before the launch row, the order triage, rule tasks
  and mute expiry now take as well. During the rolling update, writers of the previous version (which take
  the launch row first) and of this version may meet in a deadlock on the same launch; PostgreSQL breaks
  it and the transaction runs again (`fastproof_db_tx_retries_total`).
- **Live notifications** of stored results are sent right after the commit instead of inside the
  transaction, so the commits of writers no longer queue behind PostgreSQL's notification lock.
- **Late results.** Results stored after their launch finished queue the launch for code sync again.
- **Old launches.** Results written into a launch whose monthly partition retention already dropped
  (a reopened manual run) recreate that partition instead of landing in the default partition.
- **Deleting a launch while it is written.** Writers of a launch share an advisory lock of it;
  deleting the launch, closing or reopening its manual run, adding items to it and rolling it up take
  it exclusively first, so they wait only for the writers in flight, not for a burst of writers to end.
- **Topics created again.** The writers remember the record their committed offset follows
  (migration `0801_kafka_offsets_last_record`, two nullable columns on `kafka_offsets`); a consumer that
  finds another record there (the topic was deleted and created again, or the broker lost its data) reads
  the new log from its start (`fastproof_kafka_offset_resets_total`).
- **Uploads of deleted launches.** An upload whose launch is deleted while it is processed stops at once
  (metric `fastproof_ingest_jobs_total{outcome="launch_deleted"}`); attachment content it had stored is
  collected like other unlinked attachments.
- **Metrics.** `fastproof_analysis_rechecked_series_total` gains a `phase` label (`before_lock`, `locked`);
  new histograms `fastproof_analysis_stats_lock_wait_seconds` and `fastproof_analysis_stats_locked_seconds`.

### Log events in batches (optional)

`FASTPROOF_OUTBOX_LOG_EVENTS=batch` makes the writers announce stored log lines with one `log.chunks`
event per launch and write instead of one `log.chunk` event per chunk (format 2: `{"v": 2, "launchId",
"lines", "chunks": [{"id", "resultId", "attempt", "firstSeq", "lastSeq", "lines"}]}`, at most 200 chunks
per event). The sinks of this release read both. The default stays `chunk` for this release: sinks of
earlier versions and consumers of the `events` topic outside FastProof skip events they do not know, so
switch to `batch` only once every sink replica runs this release and outside consumers read `log.chunks`.
Before rolling back to an earlier release (or starting sinks of one) after `batch` was on, set `chunk` again
and wait until the sinks have caught up (`fastproof_sink_lag_seconds`, or the outbox and `events` consumer
lag at 0): an earlier sink skips `log.chunks` events and moves past them, and those log lines never reach
ClickHouse or OpenSearch.

## 0.2.0-dev1: faster launch explorer

The tree of a launch is counted in the database and the explorer keeps the aggregates of finished launches
(see [Launch explorer](../guide/launch-explorer.md#large-launches)). What to know:

- Migration `0770_explorer_perf` adds the nullable columns `results.label_values` (each label name with its
  values) and `results.suite_tree`, `suite_titled` (the group path of the result in the Suites tree). Adding them
  rewrites no rows, but the `alter table` needs an exclusive lock on `results` and all its partitions: while it
  waits behind a long read, new queries on results queue behind it. The migration gives up after 5 seconds of
  waiting and runs again at the next start. It also adds the function `fastproof_label_values`, the tables
  `explorer_gen` and `explorer_cache`, and triggers on `results`:
  - a deferred trigger raises the explorer counter of every launch whose results a transaction changed, once
    per launch when the transaction commits, which invalidates the cached aggregates of that launch. This holds
    for writes by replicas of the previous version during the rolling update and for SQL run by hand, so the
    cache stays correct with mixed versions. The counter row is locked only at commit, after every other lock of
    the transaction. In a bench of 100 000 results no difference in ingest speed showed above the run-to-run
    noise;
  - when a row's labels, suite path or full name change without this version's code (an old replica, manual
    SQL), `label_values` is recomputed and `suite_tree` is cleared, so the explorer computes the suite path from
    the row again.
- The scheduled job `explorer.backfill` (every minute, 30 seconds of work per run, 500 results per transaction)
  walks the results once in id order: it fills `label_values`, `suite_tree`, and `attachment_kinds` of results of launches
  created before migration `0600` (which had none, so the attachment filter missed them). Progress is kept in
  `analysis_state` (`explorer.results.backfill`), so the job resumes after a restart. Metrics:
  `fastproof_explorer_backfill_scanned_total`, `fastproof_explorer_backfill_updated_total`, and the gauges
  `fastproof_explorer_backfill_results_scanned` and `fastproof_explorer_backfill_done` (1 when finished).
- Results that replicas of the previous version store during the rolling update have no `label_values` or
  `suite_tree`, and rows they update lose `suite_tree`; the explorer computes these when it reads them, which is
  slower but gives the same tree. The backfill does not revisit them once it has finished. It rewrites every
  older result once, so expect the results table to grow until autovacuum reuses the space. It locks rows in id
  order, skips rows another transaction holds (retried after the walk) and waits at most half a second for a
  lock, so it does not deadlock with triage or ingest.
- The job `explorer.cache.prune` (hourly) removes cached aggregates older than 7 days.
- `GET .../labels` and `GET .../facets` gain `partial`; `GET .../clusters` and `GET .../logs` take `env`.
- `GET .../launches/{id}/results` now takes a heavy-query slot, like the tree (429 or 503 with `Retry-After`
  when the caller or the server is busy).
- A result with several values of a grouping label is now in the group of each value (it was placed by its first
  value), and an empty label value counts as no value in the filters and the **(none)** groups.

## 0.2.0-dev1: video serving and S3 by default

The content route of attachments now answers byte ranges and conditional requests, and `<video>` elements load
attachments through short-lived signed [media URLs](../reference/api.md#attachment-content-and-media-urls).
What to know:

- Migration `0700_blob_identity` adds the table that records which blob store holds the attachments (see
  [Blob store identity](configuration.md#blob-store-identity)).
- Media URLs are signed with a key that combines a database secret and `FASTPROOF_MEDIA_URL_KEY`. The Helm chart
  creates that secret once (`<release>-fastproof-media-key`) and keeps it; outside Helm, set the same value on
  every replica. Without it each process signs with a key of its own and URLs only work on the replica that issued
  them.
- New settings with defaults: `FASTPROOF_MEDIA_URL_TTL_SECONDS` (300), `FASTPROOF_MEDIA_MAX_STREAMS` (256),
  `FASTPROOF_MEDIA_STREAM_TIMEOUT_SECONDS` (60), `FASTPROOF_MEDIA_KEY_RELOAD_SECONDS` (30).
- Metrics gain `media_urls_issued_total`, `media_url_rejections_total{reason}`, `attachment_bytes_served_total`
  and `attachment_streams_refused_total`.

### Seekable copies of videos

A new background job, `media.prepare`, makes [seekable copies](../reference/api.md#seekable-videos) of WebM
and MP4 attachments that need them, existing ones included: after the upgrade it works through the stored videos a
few at a time, oldest first. Two migrations add the column `attachments.media_state`, the table
`attachment_media` and a partial index built concurrently. Each copy is stored next to its original (under
`projects/<key>/derived/`) and needs as much space again as the videos that get one; recordings that already seek
well get none. The job downloads one video at a time to `FASTPROOF_SPOOL_DIR` and writes the copy there, so the
spool needs twice the size of the largest video (the job takes two of the spool slots that uploads share, and leftover
files of a stopped process are removed after the job's time limit). Set `FASTPROOF_MEDIA_PREPARE=false` to turn it off. Metrics gain
`media_prepare_total{outcome}`, `media_prepare_seconds` and `media_prepare_bytes_total`.

### Attachments default to S3

The Helm chart's attachment storage default changes from a volume (`blob.backend: fs`) to object storage:
with `blob.backend` unset, the chart deploys the bundled Garage and uses it, unless `blob.s3.endpoint` names an
external S3 service. The setting `garage.enabled` is now `true` by default and only has an effect while the
backend is `s3` and no endpoint is set. Setting `blob.backend: fs` keeps the volume, as before; the volume
claim then carries `helm.sh/resource-policy: keep` and `argocd.argoproj.io/sync-options: Prune=false`.

The chart decides the backend of an existing release from the release itself:

- **`helm upgrade` with `blob.backend` unset.** The chart reads `FASTPROOF_BLOB_BACKEND` from the release's
  ConfigMap with `lookup` and keeps `fs` for a release that stores attachments on a volume. The notes then
  suggest adding `blob.backend: fs` to your values.
- **`helm template --is-upgrade` and similar renders without cluster access** cannot read the release; the render
  stops with a message asking for an explicit `blob.backend`.
- **GitOps tools that render with `helm template` without `lookup`** have no view of the release. In such setups
  set `blob.backend` explicitly (`fs`, or `s3` with an endpoint) before updating the chart, and give the bundled
  Garage its keys through `garage.credentials.existingSecret` (a render without `lookup` creates new generated
  keys each time). The server adds a second line of defence: it records the blob store it uses, and a start
  against a different store while attachments exist is refused with a message (see
  [Blob store identity](configuration.md#blob-store-identity)).
- **Existing releases that already use `blob.backend: s3`** with an endpoint or with `garage.enabled: true` are
  unchanged.

To move attachments from a volume to S3, keep `blob.backend: fs` until you have copied the blob directory into
the bucket (the object keys are the same relative paths: `projects/<key>/attachments/<aa>/<sha256>`, for
example `rclone copy /var/lib/fastproof/blobs s3:<bucket>`), then switch to `s3` with the endpoint (or the
bundled Garage) together with `server.blobBackendMigrated: true` for one rollout, and verify a few attachments.
The `fs` volume is kept on uninstall.

## 0.2.0-dev1: test management agents, limits and version retention

- A new built-in role `agent` and permission `ai:propose` for the tokens of AI agents: they triage, draft
  cases and rules, and propose case changes over MCP, but cannot change, review or activate cases over REST
  (see [Agent tokens](../guide/mcp-copilot.md#agent-tokens)). Existing roles do not change; agents that use
  `editor` tokens keep working.
- Muting results needs the new permission `results:mute` (in `editor`; `admin` has every permission). Custom
  roles in `FASTPROOF_ACCESS_FILE` that hold `results:triage` and should keep muting need `results:mute` added.
- Migration `0790_tm_people` adds the table of people the assignee picker lists (members of bound OIDC groups
  who opened test management, with their display names and bound groups). Migration
  `0791_tm_index_cases_ai_drafts` builds an index concurrently for the cap on unreviewed AI drafts.
- New limits with defaults: `FASTPROOF_TM_MULTIPLYING_WRITES_PER_MINUTE` (30 per caller and replica; plan
  launches, run items, plan changes, bulk case changes answer `429 rate_limited` beyond it) and
  `FASTPROOF_TM_MAX_OPEN_PLAN_LAUNCHES` (20 open manual runs started from plans per caller and project). Raise
  them before upgrading if scripts start many plan launches under one token.
- Optional request fields now have defaults: `assign` (`none`) and `includeAutomated` (`false`) of plan
  launches, `mode` (`createOnly`) and `unknownFieldValues` (`skip`) of imports, `untestedTo` (`skipped`), the
  `body` of a case (`POST`: empty; `PUT`: kept), `format` (`zip`) of zip exports.
- Case versions can be pruned per project (`retention.caseVersionsKeep`, `retention.caseVersionsDays`; off by
  default) by the hourly job `cases.versions.prune`.
- Case numbers are taken in a short statement of their own, so parallel creates no longer wait for each other;
  a create that fails after its number was taken leaves a gap.

## 0.2.0-dev1: faster Kafka writers

The writers of Kafka mode (and ingest in `direct` mode) store results and logs with far fewer statements and
locks; see [Kafka writer](scaling.md#kafka-writer). Things to know before upgrading:

### Migrations

| Migration | Does |
|---|---|
| `0101_streaming_log_bytes` | Table `launch_log_bytes`: the log byte budget of a launch (`FASTPROOF_LOG_MAX_BYTES_PER_LAUNCH`) moves off the launch row, so log requests no longer wait for results being stored for the same launch. The table's foreign key briefly locks `launches` against writes; the migration gives up after 5 seconds of waiting for that lock and runs again at the next start |
| `0102_streaming_log_bytes_copy` | Copies the budget used so far from `launches.log_bytes` into the new table |

During the rolling update, replicas of the previous version keep charging `launches.log_bytes` while new
ones charge `launch_log_bytes`, so a launch that receives logs from both may take up to twice its log budget
until the old replicas are gone. Rolling back leaves the previous version counting from what it charged
before the upgrade. `launches.log_bytes` is no longer written; a later release drops it.

### Kafka compression

FastProof now produces its records with Snappy instead of LZ4: the writers read Snappy batches noticeably
faster, at a few percent more space on the brokers (6 % for log lines, 18 % for results in our tests).
FastProof reads every codec, so records produced before the upgrade are read as before. If anything outside
FastProof consumes the `events` topic (or the ingest topics), make sure its Kafka client has the Snappy
codec; most do, but some need a plugin (for example KafkaJS).

Brokers with a read-only root filesystem need a writable `/tmp` for the Snappy codec, or they reject the
records with `UnknownServerError` and uploads get 503. The bundled broker gets an `emptyDir` at `/tmp` from the
chart; give your own brokers one before upgrading (see [Kafka](helm.md#kafka-clickhouse-and-opensearch)).

### Bundled Kafka keeps its data

The bundled broker used to write its log into the data volume of the `apache/kafka` image instead of its
volume claim, so every restart of the broker started from empty topics. The chart now mounts the claim over
that path (`kafka.persistence.mountPath: /var/lib/kafka/data`, log in `kafka.persistence.dataDir:
/var/lib/kafka/data/kraft`). The broker restarts once during the upgrade and starts from empty topics one last
time: wait until the consumer lag (`fastproof_kafka_lag`) is 0 and hold uploads while it restarts. FastProof
creates the topics again by itself, and the consumers read the new topics from the start, so nothing written
after the restart is skipped and no pod has to be restarted.

### PostgreSQL sizing

The bundled PostgreSQL now gets `max_connections` 120, `shared_buffers` 256MB, `effective_cache_size` 768MB and a
memory limit of 1536Mi (from 1Gi), and the chart refuses pool sizes the database cannot carry; see
[PostgreSQL memory and connections](scaling.md#postgresql-memory-and-connections). An upgrade with many pods
or large `database.maxConnections` may now fail with the numbers: lower `database.maxConnections`, or raise
`max_connections` together with the memory limit. The new limit restarts PostgreSQL once and it starts with
the new settings; when you later change only `postgresql.config.*`, restart it yourself (`kubectl rollout
restart statefulset <release>-postgresql`), since the PostgreSQL chart does not restart on a configuration
change.

### Shutdown

A stop takes at most `FASTPROOF_SHUTDOWN_TIMEOUT_SECONDS` (25 s by default; the chart sets
`terminationGracePeriodSeconds` minus 5). Open event streams end at once on `SIGTERM` (browsers reconnect),
so a pod with followers of live logs no longer waits 20 s before it stops.

## Test management release

The release after 0.1.x adds [test cases](../guide/test-management.md),
[test plans and manual runs](../guide/manual-runs.md) and [imports](../guide/importing-test-cases.md).

### Roles gain permissions

Built-in roles get the new permissions automatically, and so does every existing binding and API token with
these roles:

| Role | Gains |
|---|---|
| `viewer` | `cases:read` |
| `uploader` | `cases:read`, `cases:sync` |
| `editor` | `cases:read`, `cases:sync`, `cases:write`, `cases:import`, `plans:write`, `runs:execute` |
| `tester` | New role: `projects:read`, `launches:read`, `cases:read`, `runs:execute` |
| `admin` | unchanged (`*`) |

Check before the upgrade:

- **Editors** can now create and change test cases and plans, import cases and run manual tests in their
  projects. Bind people who should only read to `viewer`, and people who only execute manual runs to `tester`.
- **CI tokens** with `uploader` can now update test cases from code (`cases:sync`), but only for launches of
  trusted branches (`main`, `master` and the CI default branch by default, see
  [Trusted launches](../guide/test-management.md#trusted-launches)). Give tokens of merge request and fork
  pipelines a custom role without `cases:sync`.
- **Custom roles** in the access file get nothing new. Add the permissions you want them to have, for example
  `cases:read` to a read-only role.

### Migrations

The release adds migrations `0500` to `0504`. They only add tables, columns, constraints and indexes, and run
online while the previous version keeps serving:

| Migration | Does |
|---|---|
| `0500_tm_cases` | Tables of cases, folders, fields, versions, keys, attachments and AI suggestions; columns `case_id` and `kind` of the existing test identities; their constraints are added without checking existing rows |
| `0501_tm_runs` | Columns of managed plans and of launches (`test_plan_id`, `manual_state`, manual counters, `created_by_can_sync`), the link from results to run items, and the tables of plan items, run items, step results, the code sync queue and background jobs |
| `0502_tm_index_test_cases_case` | An index built with `CREATE INDEX CONCURRENTLY`, outside a transaction |
| `0503_tm_fk` | Validates the constraints of `0500` and `0501` against existing rows, without blocking writes |
| `0504_tm_index_test_cases_unlinked` | A second concurrent index |

On large installations `0502` to `0504` read the whole table of test identities; plan a few minutes for them.
The previous version runs unchanged against the new schema, which is what makes the rolling update safe.

### Cases for existing tests

Ten minutes after the upgrade (`FASTPROOF_TM_BACKFILL_DELAY`), the scheduler queues a backfill once per
project that has launches from before the upgrade and code sync on: every existing test with results on a trusted branch gets a case under the folder `Automated`,
numbered in the order the tests were first seen, and an existing `ALLURE_ID` becomes the case's key. Tests
seen only on other branches stay unlinked. The job runs in the background on the replicas with the
`scheduler` role and does not slow down ingest; 100 000 tests take less than ten minutes.

- Projects whose main branch is not `main` or `master`: set `caseSync.branches` and run the backfill again,
  see [After an upgrade](../guide/test-management.md#after-an-upgrade-cases-for-existing-tests).
- Projects that should not get cases from code: set `"caseSync": {"enabled": false}` within those ten
  minutes (or start the server with a longer `FASTPROOF_TM_BACKFILL_DELAY`); such projects are skipped for
  good and get a backfill only when someone starts it. Cases already created can be moved to the trash in
  bulk.

### Other changes

- Launches started from a plan or with run items keep their manual runs: `retention.rawDays` and
  `launchesKeep` no longer delete them, and the history rollup keeps them. They are deleted only when
  `retention.manualDays` is set (default `0`, keep forever).
- The limit of 1000 test plans per project now counts only plans made with `fastproof testplan --from-launch`
  and `--test-case`; managed plans do not count.
- New notification event `manualRunClosed`. Closing the manual run of a finished launch sends a second round of
  messages for that launch, see [Notifications](../guide/notifications.md#events).
- The CLI reports the CI default branch (`vcs.defaultBranch`) of GitLab CI and GitHub Actions. Update the CLI in
  your CI images so that `useCiDefaultBranch` can trust it.
- New server settings `FASTPROOF_TM_*` for the limits of test management, all with defaults (see
  [Limits](limits.md#test-management)). The Helm chart has no values for them; set them with `server.extraEnv`
  when needed.
- The API only gains fields: `Launch` has `testPlanId` and `manual`, results have `source`, `caseNumber` and
  `runItemId`, and launch `vcs` has `defaultBranch`.

### Rolling back

Rolling back to 0.1.x is not supported once anyone has started a manual run: the older version does not know
manual runs, and its retention and history rollup would delete those launches with their results. Before any
manual run exists, the 0.1.x binary still works against the migrated database. Otherwise restore the backup
taken before the upgrade.
