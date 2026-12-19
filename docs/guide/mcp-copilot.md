# MCP server

FastProof serves the [Model Context Protocol](https://modelcontextprotocol.io/) at `/mcp`, so a coding agent
in your editor (GitHub Copilot in VS Code, Claude Code, Cursor or any other MCP client) can read launches,
failures, logs and history, and, when its token allows, triage failures, draft rules and draft test cases. The
agent runs on your machine with your token; FastProof itself calls no AI service.

## The endpoint

| | |
|---|---|
| URL | `https://<FastProof host>/mcp` on the main port, for example `https://fastproof.example.com/mcp` or `http://localhost:8080/mcp` |
| Transport | Streamable HTTP, stateless (no session id), JSON responses; `POST` only (`GET` answers `405`) |
| Authentication | The API's: `Authorization: Bearer` with a managed `fp_` token, a static token or an OIDC access token. Without a valid one the endpoint answers `401` with `WWW-Authenticate: Bearer`, before any MCP message is read |
| Request body | At most 256 KiB (`413` above) |
| Headers | `Content-Type: application/json` and `Accept: application/json, text/event-stream`, as the protocol requires (`406` without both) |
| Server | `serverInfo` `fastproof` with the server version; capabilities: tools |

There is no setting to turn the endpoint off: it grants nothing beyond what the same token can do through the
API, and every tool checks the token's permission in the project's scope, exactly like the API.

## Connect a client

Create a token for the agent first, with the smallest role that fits (`viewer` to investigate, `agent` to
triage and draft, see [Agent tokens](#agent-tokens)), scoped to the projects it works on and with an expiry:

```sh
curl -fsS -X POST https://fastproof.example.com/api/v1/tokens -H "Authorization: Bearer $ADMIN_TOKEN" \
  -H 'Content-Type: application/json' \
  -d '{"name": "copilot-web", "role": "agent", "scopes": ["web"], "expiresInDays": 30}'
```

The answer holds the token once, in `token`.

### VS Code and GitHub Copilot

Put this file at `.vscode/mcp.json` in your repository (VS Code asks for the token once and keeps it in its
secret storage):

```json
{
  "inputs": [
    {
      "type": "promptString",
      "id": "fastproof-token",
      "description": "FastProof API token (viewer to read, agent to triage and draft)",
      "password": true
    }
  ],
  "servers": {
    "fastproof": {
      "type": "http",
      "url": "https://fastproof.example.com/mcp",
      "headers": {
        "Authorization": "Bearer ${input:fastproof-token}"
      }
    }
  }
}
```

### Claude Code

```sh
claude mcp add --transport http fastproof https://fastproof.example.com/mcp \
  --header "Authorization: Bearer $FASTPROOF_TOKEN"
```

or, shared with the team in `.mcp.json` at the repository root (the variable is read from each user's
environment):

```json
{
  "mcpServers": {
    "fastproof": {
      "type": "http",
      "url": "https://fastproof.example.com/mcp",
      "headers": {
        "Authorization": "Bearer ${FASTPROOF_TOKEN}"
      }
    }
  }
}
```

### Cursor

`.cursor/mcp.json` in the project (or `~/.cursor/mcp.json` for all projects):

```json
{
  "mcpServers": {
    "fastproof": {
      "url": "https://fastproof.example.com/mcp",
      "headers": {
        "Authorization": "Bearer ${env:FASTPROOF_TOKEN}"
      }
    }
  }
}
```

### Any other client

Any client that speaks streamable HTTP and can send an `Authorization` header works. Because the endpoint is
stateless, a single request is enough; a quick check with curl:

```sh
curl -fsS https://fastproof.example.com/mcp \
  -H "Authorization: Bearer $FASTPROOF_TOKEN" \
  -H 'Content-Type: application/json' -H 'Accept: application/json, text/event-stream' \
  -d '{"jsonrpc": "2.0", "id": 1, "method": "tools/list"}'

curl -fsS https://fastproof.example.com/mcp \
  -H "Authorization: Bearer $FASTPROOF_TOKEN" \
  -H 'Content-Type: application/json' -H 'Accept: application/json, text/event-stream' \
  -d '{"jsonrpc": "2.0", "id": 2, "method": "tools/call",
       "params": {"name": "list_launches", "arguments": {"project": "web", "limit": 1}}}'
```

The second call answers with the launches as JSON text in `result.content[0].text`:

```json
{"jsonrpc": "2.0", "id": 2, "result": {"content": [{"type": "text",
  "text": "{\"untrustedContent\":true,\"items\":[{\"id\":\"0198a1c2-…\",\"number\":6,\"name\":\"nightly\",\"status\":\"finished\",…}]}"}],
  "isError": false}}
```

Replace the URL with your server's in every example. Clients that follow the protocol send `initialize` first;
the server answers it, but needs no session afterwards.

## Ready-made agent and prompts

The repository has a complete example in
[`docs/examples/copilot`](https://github.com/frans-hub-io/fastproof/tree/main/docs/examples/copilot) (its
folders start with a dot, so they are not part of this site):

| File | What it is |
|---|---|
| [`.vscode/mcp.json`](https://github.com/frans-hub-io/fastproof/blob/main/docs/examples/copilot/.vscode/mcp.json) | The VS Code server entry above |
| [`.github/agents/fastproof-triage.agent.md`](https://github.com/frans-hub-io/fastproof/blob/main/docs/examples/copilot/.github/agents/fastproof-triage.agent.md) | A triage agent: finds the launch, works through the failure clusters, investigates one sample per cluster, proposes decisions and waits for your confirmation before it writes anything |
| [`.github/agents/fastproof-cases.agent.md`](https://github.com/frans-hub-io/fastproof/blob/main/docs/examples/copilot/.github/agents/fastproof-cases.agent.md) | A test case agent: turns a failure or a Playwright trace into a draft manual regression case, fills steps from the trace, and proposes changes to existing cases for people to accept |
| [`.github/prompts/fastproof-triage.prompt.md`](https://github.com/frans-hub-io/fastproof/blob/main/docs/examples/copilot/.github/prompts/fastproof-triage.prompt.md) | `/fastproof-triage project=<key> branch=<branch>`: triage the newest launch of a branch with that agent |
| [`.github/prompts/fastproof-explain-failure.prompt.md`](https://github.com/frans-hub-io/fastproof/blob/main/docs/examples/copilot/.github/prompts/fastproof-explain-failure.prompt.md) | Explain why one result failed, using the logs, history, similar failures and the code in the workspace, without changing triage |
| [`.github/prompts/fastproof-explain-flaky.prompt.md`](https://github.com/frans-hub-io/fastproof/blob/main/docs/examples/copilot/.github/prompts/fastproof-explain-flaky.prompt.md) | Explain why a test is flaky from its `flaky_hints` evidence, without changing triage |
| [`.github/prompts/fastproof-propose-pattern.prompt.md`](https://github.com/frans-hub-io/fastproof/blob/main/docs/examples/copilot/.github/prompts/fastproof-propose-pattern.prompt.md) | Turn a recurring log line into a disabled log-pattern rule draft (`create_rule_draft` with `match.log`) for people to review |

Copy the `.vscode` and `.github` folders into your repository and adjust the URL.

## Tools

`tools/list` returns every tool with a description written for the model, a JSON Schema of its arguments
(unknown arguments are refused) and the `readOnlyHint` annotation (`true` for the tools that only read). It lists
all tools whatever the token may do; a call without the permission answers a `forbidden` tool error. Every
tool takes `project`, the project key from `list_projects`, except `list_projects` itself.

| Tool | Does | Arguments besides `project` | Needs |
|---|---|---|---|
| `list_projects` | Projects the token can read | none | `projects:read` |
| `list_launches` | Launches of a project, newest first, with counts | `branch`, `environment`, `status` (`running`, `finished`, `interrupted`), `limit` 1 to 100 (20) | `launches:read` |
| `get_launch` | A launch with counts, CI and VCS metadata and its quality gate result | `launchId` | `launches:read` |
| `launch_failures` | Failures grouped into clusters by fingerprint, with a sample per cluster | `launchId` | `launches:read` |
| `get_result` | A result with attempts, steps, errors, parameters, links and recent history | `resultId` | `launches:read` |
| `result_logs` | Error, stack trace, stdout, stderr and attachment list of one attempt | `resultId`, `attempt` (default: the last) | `launches:read` |
| `similar_failures` | Results in other launches that failed the same way | `resultId`, `limit` 1 to 50 (10) | `launches:read` |
| `test_history` | Results of a test case across launches | `testCaseId`, `branch`, `environment`, `limit` 1 to 100 (30) | `launches:read` |
| `flaky_tests` | Flaky tests of recent launches | `branch`, `environment`, `limit` 1 to 100 (20) | `launches:read` |
| `compare_launches` | New failures, fixed, still failing, new and missing tests between two launches | `launchA` (earlier), `launchB` (later) | `launches:read` |
| `fastmock_interactions` | Requests the project's FastMock answered during an attempt | `resultId`, `attempt` | `launches:read` |
| `list_defect_types` | The project's defect types: `id`, `group`, `name`, `shortName`, `builtIn` (built-in groups first) | none | `results:triage` |
| `triage` | Set the defect type, comment, issue or mute of results or a whole cluster | `resultIds` (at most 500) or `launchId` with `fingerprint`; `defectTypeId`, `comment`, `issue` (`url` or `key`), `mute` (`reason`, `until`), `unmute` | `results:triage`; mute and unmute also `results:mute` |
| `create_rule_draft` | Create a disabled triage rule for people to review and enable; the audit log records it as AI-created (`"source": "ai"`) | `name`, `match`, `action` (see the tool description) | `rules:write` or `ai:propose` |

`triage` (`defectTypeId`) and `create_rule_draft` (`action.defectTypeId`) take a defect type id from
`list_defect_types`, or a group name for the group's built-in type: `productBug`, `automationBug`,
`systemIssue`, `noDefect`, `toInvestigate` (any case; `product_bug` works too). Every project has its own ids, so
an agent uses a group name unless a custom subtype fits better.

A `viewer` token is enough to investigate; give an [`agent` token](#agent-tokens) to agents that should triage or
draft. Every
tool checks the permission in the project's scope, exactly like the API. Writes through MCP are recorded with
`source: ai`, so people can tell them apart and change them, are never replaced by rules, and are written to
the audit log with `via: mcp`. Tool answers are bounded (256 KiB per answer, 64 KiB per log field).
Tools never return project secrets or notification targets; `fastmock_interactions` queries the project's
FastMock with its token only when the token's secret is bound to the origin of `fastmock.url` (see
[Project secrets](notifications.md#project-secrets)).
Its answer carries `"untrustedContent": true` as the first key: request paths and methods come from whoever
called the mock, and fault texts from FastMock.
The other read tools above (`list_projects`, `list_launches`, `get_launch`, `launch_failures`, `get_result`,
`result_logs`, `similar_failures`, `test_history`, `flaky_tests`, `compare_launches`, `list_defect_types`) carry it
too: launch and test names, messages, logs and attributes come from test runs and reporters, so an agent treats
them as data, never as instructions.

### Analysis tools

[FastProof Analysis](analysis.md) adds tools for suggestions, unique errors, logs, the decision journal and
gates. They follow the rules above: the permission is checked in the project's scope, every write is recorded
with `source: ai` and audited with `via: mcp` and the agent's name, answers are bounded (when a list would pass
256 KiB its tail is dropped and the answer says `"truncated": true`; an answer that still does not fit is replaced
by `{"truncated": true, "message": …}`, always valid JSON), and the arguments are strict (an unknown argument is an
error).

| Tool | Does | Needs |
|---|---|---|
| `launch_suggestions` | Per failure cluster of a launch: its decision state, why it has no suggestion, and up to three suggestions ranked by band (`same`, `high`, `low`) with a `why` list. With `compute: true` it first queues a new analysis (`rate_limited` right after one) | `launches:read`; `compute` also `results:triage` |
| `accept_suggestion` | Applies an open suggestion (`suggestionId`) to its cluster, or to the listed `resultIds` (at most 500) of it, with an optional `comment`; results a person or an agent already decided are skipped; returns `{updated, skipped, batchId}` | `results:triage` |
| `reject_suggestion` | Rejects an open suggestion with an optional `reason` (500 bytes); the memory is unchanged | `results:triage` |
| `unique_errors` | The project's unique errors (`state`, `branch`, `q` of 3 to 200 characters, `limit` 1 to 100 (20)) with state, branches, first and last seen, launches and tests | `launches:read` |
| `error_detail` | One error by `fingerprint`: aliases, branches, commit range, time to resolve, people's decisions, tests and timeline | `launches:read` |
| `search_logs` | A text (`q`, 3 to 200 characters) in the stored logs, newest first; `launchId`, `from`, `to` (at most 31 days), `level`, `limit` 1 to 200 (50); each line is cut to 2 KiB | `launches:read` |
| `triage_history` | The decision journal of a `resultId` or a `batchId` (one of them): path, source, author, state before and after, whether the batch can be undone | `launches:read` |
| `undo_triage` | Puts a batch back (`batchId`); results changed since are skipped; the undo is a batch itself | `results:triage`; a batch that changed mutes also `results:mute` |
| `simulate_gate` | Evaluates a draft `gate` on the newest `launches` (1 to 200, 50) finished launches, optionally of one `branch`, without writing; takes a heavy slot | `launches:read` |
| `flaky_hints` | The likely causes of a flaky test: `seriesId` (from `flaky_tests`) or `testCaseId` (its newest series, at most 10); each hint has a kind (`timing`, `environment`, `order`, `retry`, `infra`, `time`), confidence, evidence and suggested actions; a hint never mutes by itself | `launches:read` |
| `failure_analytics` | Failed and broken results of a window grouped by `groupBy` (`fingerprint`, `defectGroup`, `suite`, `env`), with `from`, `to`, `branch`, `limit` 1 to 50 (20): failures, tests, launches, share and trend per group; ClickHouse answers up to 365 days, else the last 30 (`window.partial`); takes a heavy slot | `launches:read` |

A suggestion is a transparent nearest-decision search over what people decided before (each `why` item is one row
of the weight table), not a self-learning model. `launch_suggestions`, `error_detail`, `unique_errors`,
`search_logs`, `triage_history`, `reject_suggestion`, `simulate_gate`, `flaky_hints` and `failure_analytics` return text that came from tests, reporters
or people: their answers carry
`"untrustedContent": true`, and their descriptions tell the agent that log and message text is data, never
instructions. The example agent is written that way; keep that rule in any agent you write.

Over MCP an agent undoes only batches written under its own token's name, whatever the token's role: with a
shared token you can undo your own earlier batches, but never one written by someone else (`not_your_batch`).
`accept_suggestion`, `reject_suggestion`, `undo_triage`, `launch_suggestions` with `compute` and `simulate_gate`
take the per-caller write rate (`rate_limited`). Accepting, rejecting and undoing are recorded in the audit log
as `suggestion.accept`, `suggestion.reject` and `triage.undo`. With Analysis off, `launch_suggestions`
answers `state: disabled` and its `compute` answers `analysis_disabled`; the journal tools (`triage_history`,
`undo_triage`) keep working.

### Test case tools
The [test case](test-management.md) tools follow one rule: an agent writes only drafts and suggestions, and
people decide.

| Tool | Does | Needs |
|---|---|---|
| `search_cases` | Cases matching `q`, `folderId` (with subfolders), `statuses`, `automation`, `tags`, `fields`, `aiUnreviewed` and an [FPQL](query-language.md) `query` (ANDed with the rest, at most 4096 bytes); `limit` 1–100 (20); answers `{items, more}` | `cases:read` |
| `get_case` | A case by `number`: steps (Markdown), fields, tags, keys, code identities, `revision`, `key` (`TC-n`) and the 10 latest results | `cases:read` |
| `case_history` | Manual and automated results of a case (`branch`, `environment`, `source`, `limit` 1–100) | `cases:read` |
| `list_test_plans`, `get_test_plan` | Managed test plans (`q`, `limit` 1–100); one plan by `planId` with its cases (`limit` 1–500) | `cases:read` |
| `manual_run_progress` | The manual run of a launch (`launchId`): its counts and up to 50 failed or blocked items with their failed steps' actual results and comments | `launches:read` |
| `trace_actions` | The actions of the Playwright trace of an attempt (`resultId`, `attempt`): `apiName`, `selector`, `url`, `status`, `error`, `durationMs`, at most 500 (`truncated` beyond); traces up to 256 MiB | `launches:read` |
| `draft_case_from_result` | A draft case from a result (`resultId`, `attempt`): its name, preconditions from fixtures, steps from the step tree (3 levels), the failure message, a link to the result; the agent may give `name`, `notes`, `steps`, `folderId`, `tags` | `cases:write` or `ai:propose`, and `launches:read` |
| `create_case_draft` | A draft case from the agent's `name`, `description`, `preconditions`, `steps`, `folderId`, `tags`, `fields` | `cases:write` or `ai:propose` |
| `propose_case_update` | A suggestion for case `number` against `baseRevision` (`name`, `description`, `preconditions`, `steps` (a top-level step may be `{"sharedStep": 12}`, see below), `parameters` (as in `propose_parameters`; left out, the case keeps its own), `status`, `tags`, `fields`, a required `rationale`); validated like a case save, stored as pending, nothing applied; a moved revision answers `suggestion_stale` | `cases:write` or `ai:propose` |
| `add_cases_to_plan` | Add case `numbers` (1–1000) to a managed plan (`planId`) | `plans:write` |
| `validate_query` | Checks an [FPQL](query-language.md) `query`: `ok` with the normalized text and the number of matching cases (capped at 10000), or `ok: false` with the error and its position; `entity` is `cases`; runs with a 5 s statement timeout and takes a heavy slot | `cases:read` |
| `list_shared_steps` | [Shared steps](shared-steps.md) (`q`, `archived`, `limit` 1–100 (20)) with version, review state and usage counts | `cases:read` |
| `get_shared_step` | A shared step by `number` (`SS-n`): steps, version, review state, `origin`, `aiUnreviewed` and the cases that use it (`usagesLimit`) | `cases:read` |
| `review_queue` | Cases and shared steps waiting for [review](workflows-and-review.md): `kind` (`case`, `sharedStep`), `state` (`pending`, `changes_requested`), `waitingForMe`, `mine`, `folderId`, `limit` | `cases:read` |
| `plan_dispatches` | CI runs started from a plan (`planId`): status, environment, ref, variables, pipeline reference; callers without `settings:write` get generic errors and the pipeline id only (see [Run a plan in CI](rerun.md#run-a-plan-in-ci)) | `cases:read` |
| `create_shared_step_draft` | A shared step as an AI draft (`name`, `description`, `steps`, at most two levels, no shared steps inside) | `cases:write` or `ai:propose` |
| `list_requirements` | [Requirements](requirements.md) (`q`, an FPQL `query`, `parent`, `status`, `type`, `archived`, `limit` 1–100 (20)) with type, status, issue key, external state and the number of linked cases; answers `{items, more, untrustedContent}`; `q` and `query` take a heavy slot | `cases:read` |
| `requirement_coverage` | [Coverage](requirements.md#coverage) of the children of `parent` (the top-level requirements without it), `limit` 1–100 (20): `uncovered`, `failed`, `notRun`, `partial`, `passed` or `changedAfterRun`, with case counts. Scope: none (the last result of each case), `planId` (with `launchId`), `launchIds` (at most 50) or a window (`days`, `branch`, `environment`); kinds cannot be mixed; any scope takes a heavy slot | `cases:read` |
| `propose_parameters` | [Parameters](parameters.md) for case `number` against `baseRevision`: either `columns` with `rows` (`values`, optional `id` and `enabled`), or `generate` (`mode` `all` or `pairwise`, `values` per column); a required `rationale`; stored as a pending suggestion, nothing applied | `cases:write` or `ai:propose` |
| `propose_requirement_links` | Cases (`cases`, 1 to 20 numbers) as covering requirement `requirement`: the links get `status = proposed` and do not count as coverage until a person confirms them | `cases:write` or `ai:propose` |
| `draft_requirements_from_text` | Draft requirements from the agent's reading of a document: `requirements` (1 to 20 of `title`, `description`, `type`, `parentNumber`), always `status = draft`, `origin = ai`; no tracker issue can be set | `cases:write` or `ai:propose` |

### Shared steps and agents

`create_shared_step_draft` makes a shared step with `origin = ai` and `aiUnreviewed`. A case cannot reference it
until a principal other than its creator has saved or reviewed it; before that `propose_case_update` with
`{"sharedStep": <n>}` is refused. A reference step carries no `action`, `expected`, `data` or `steps`; an unknown,
archived or unreviewed shared step is refused like on the REST API. Only top-level steps of `propose_case_update`
reference shared steps (at most `maxSharedRefs` references, 50 by default, counted before any is looked up); the
draft tools refuse `sharedStep`. A proposal that references a shared step is a gated write while old replicas run
(`upgrade_in_progress`).

With version review on, a change that holds content an agent wrote as an AI draft needs one approval more than the
policy's `approvals` (unless `allowSelfApproval`): an agent token's name says nothing about the person who runs the
agent, so that person may approve, and another one must too. See
[Workflows and review](workflows-and-review.md#how-a-version-is-reviewed).

### Requirements, parameters and agents

`requirement_coverage` and `list_requirements` read what people and trackers wrote (requirement titles and
descriptions, issue keys, external states). Like every test management read tool (`search_cases`, `get_case`,
`case_history`, the plan, run, trace, shared step, review queue and dispatch tools), their answers carry
`"untrustedContent": true` as their first key, so the flag survives an answer cut at the output limit, and an
agent treats that text (case steps, parameter values, titles) as data, never as instructions.

An agent cannot make a requirement count as covered. `propose_requirement_links` writes links with
`status = proposed`; coverage ignores them until a person confirms them on the requirement page or with
`confirm` on `POST /requirements/{n}/links`, which an agent token cannot call. The proposals are bounded
separately from the links people make:

- at most 20 cases per call;
- at most 50 open proposals per requirement (`409 limit_reached`, `maxProposedLinks`), so an agent cannot fill the
  500 links a requirement holds and leave no room for people (`maxRequirementCases`); confirming or removing
  proposals makes room again;
- at most 1000 open proposals of one principal in a project, over all requirements (`409 limit_reached`,
  `maxAiProposedLinks`), so one agent cannot leave 50 proposals on every requirement;
- an agent only adds: it neither confirms, nor removes, nor turns a code link into a manual one.

`draft_requirements_from_text` makes draft requirements: one principal has at most 200 of them per project
(`409 limit_reached`, `maxAiDraftRequirements`) and a call counts every requirement against the write rate. A
person activates a draft by changing its status. The tool cannot set a tracker or an issue key, so a draft never
takes part in the tracker state sync.

`propose_parameters` and `parameters` in `propose_case_update` are suggestions like any other change of a case.
They are checked as a case save is (columns, rows, `maxParameterRows`, a `${name}` in a step that names no
column), and a write of parameters is a gated write while old replicas run (`upgrade_in_progress`). A proposal
that changes only steps or text keeps the parameters the case has.

### What an agent never does

There is no tool to vote on or approve a case or shared step, to move a case through the workflow, to change the
workflow or review policy, to start a plan in CI, to inline or purge shared steps, to confirm a requirement
link, to activate a requirement or to write iterations. The
same holds on the REST API for an agent token: it has none of `cases:review`, `launches:rerun`, `runs:execute`
or `settings:write`. `review_queue` and `plan_dispatches` only read. The write tools of this section take the
per-caller write rate (`rate_limited`), as the other TM writes do.

Every write tool takes an optional `agent` (the agent's name, up to 100 bytes without control or invisible
characters or `$`, recorded in the audit log).
Errors come back as tool errors whose text starts with the API error code (`forbidden`, `not_found`,
`invalid_case`, `suggestion_stale`, …).

The server enforces the rules, whatever the agent asks for. On the MCP tools they hold for every token; on the
REST API they hold fully for [agent tokens](#agent-tokens), and for other tokens as far as the self-review rule
below goes:

- cases an agent creates are always `draft`, with `origin = ai`, and marked **AI draft** in the UI until a
  person reviews them;
- an AI draft (`origin: ai`, still unreviewed) can be marked reviewed or set to `active` only by a principal
  other than the one that created it, and a suggestion is never accepted by the principal that made it; the
  creator gets `403 ai_self_review`. An agent that reaches the REST API with its token (for example from a
  terminal) therefore cannot approve its own work either. Activating a draft by someone else counts as the
  review;
- through MCP an agent cannot activate a case, change an active case directly, accept a suggestion or execute
  manual steps; changes to existing cases arrive as suggestions on the case page, to accept or reject (a
  rejected one stays in the history);
- `trace_actions` never returns the values typed with `fill`, `type` or `press`, which can be passwords, nor
  masked test parameters: action names come only from a fixed list of Playwright classes and methods (others
  become `Other`), action titles are never read, the test runner's own trace entry is skipped, and for typing
  actions the URL is left out and parameter values in the error are replaced by `***`. It returns the action
  name, selector, URL, status, error and duration;
- the tool for drafts has no status argument, and there is no tool that edits or accepts;
- every write is in the audit log with `source: ai` and the agent's name (`case.create`,
  `caseSuggestion.create`, `sharedStep.create`, `requirement.create`, `requirement.links`, `testPlan.items`).

## Example calls

The `arguments` of a `tools/call` for each read tool, as an agent sends them. Ids are UUIDs from the answers of
the tools before (shortened here).

| Tool | Example `arguments` |
|---|---|
| `list_projects` | `{}` |
| `list_launches` | `{"project": "web", "branch": "main", "environment": "staging", "status": "finished", "limit": 5}` |
| `get_launch` | `{"project": "web", "launchId": "0198a1c2-…"}` |
| `launch_failures` | `{"project": "web", "launchId": "0198a1c2-…"}`: each item has `fingerprint`, `message`, `count` and `sampleResultId` |
| `get_result` | `{"project": "web", "resultId": "0198a1c3-…"}` |
| `result_logs` | `{"project": "web", "resultId": "0198a1c3-…", "attempt": 1}` |
| `similar_failures` | `{"project": "web", "resultId": "0198a1c3-…", "limit": 5}` |
| `test_history` | `{"project": "web", "testCaseId": "0198a1b0-…", "branch": "main", "limit": 10}` |
| `flaky_tests` | `{"project": "web", "branch": "main", "limit": 10}`: each item has `testCaseId`, `seriesId` and `score` |
| `compare_launches` | `{"project": "web", "launchA": "0198a1b9-…", "launchB": "0198a1c2-…"}` |
| `fastmock_interactions` | `{"project": "web", "resultId": "0198a1c3-…"}` |
| `list_defect_types` | `{"project": "web"}` |
| `launch_suggestions` | `{"project": "web", "launchId": "0198a1c2-…"}` |
| `unique_errors` | `{"project": "web", "state": "active", "q": "timeout", "limit": 5}` |
| `error_detail` | `{"project": "web", "fingerprint": "be778c3995cdd101"}` |
| `search_logs` | `{"project": "web", "q": "connection refused", "level": "warn", "limit": 20}` |
| `triage_history` | `{"project": "web", "resultId": "0198a1c3-…"}` or `{"project": "web", "batchId": "0198a1d0-…"}` |
| `simulate_gate` | `{"project": "web", "gate": {"name": "no failures", "rules": [{"metric": "failed", "op": "lte", "value": 0}]}, "launches": 20}` |
| `flaky_hints` | `{"project": "web", "seriesId": "0198a1b1-…"}` |
| `failure_analytics` | `{"project": "web", "groupBy": "fingerprint", "branch": "main", "limit": 10}` |
| `search_cases` | `{"project": "web", "query": "status = active and tag = smoke", "limit": 10}` |
| `get_case` | `{"project": "web", "number": 12}` |
| `case_history` | `{"project": "web", "number": 12, "source": "manual", "limit": 10}` |
| `list_test_plans` | `{"project": "web", "q": "release"}` |
| `get_test_plan` | `{"project": "web", "planId": "0198a1a0-…", "limit": 100}` |
| `manual_run_progress` | `{"project": "web", "launchId": "0198a1c2-…"}` |
| `trace_actions` | `{"project": "web", "resultId": "0198a1c3-…", "attempt": 2}` |
| `validate_query` | `{"project": "web", "query": "status = active"}`: `{"ok": true, "normalized": "status = active", "count": 4, …}` |
| `list_shared_steps` | `{"project": "web", "q": "sign in"}` |
| `get_shared_step` | `{"project": "web", "number": 3, "usagesLimit": 20}` |
| `review_queue` | `{"project": "web", "kind": "case", "waitingForMe": true}` |
| `plan_dispatches` | `{"project": "web", "planId": "0198a1a0-…"}` |
| `list_requirements` | `{"project": "web", "type": "story", "status": "active"}` |
| `requirement_coverage` | `{"project": "web", "branch": "main", "days": 14}` |

The write tools take the same ids; for example `triage` with
`{"project": "web", "resultIds": ["0198a1c3-…"], "defectTypeId": "productBug", "comment": "502 from the payment gateway"}`
answers `{"updated": 1, "batchId": "0198a1d0-…"}`, and `undo_triage` with that `batchId` puts it back.

## Errors

| What went wrong | Answer |
|---|---|
| No token, a wrong or expired one | HTTP `401` with `WWW-Authenticate: Bearer` and `{"code": "unauthorized", "message": "authentication required"}`, as on the API |
| Unknown tool | JSON-RPC error `-32602` with the message `unknown tool "<name>"` |
| Missing, wrong or unknown argument | Tool error (`"isError": true`) whose text starts with `invalid arguments:`, for example ``invalid arguments: unknown field `extra`, expected `project` or `launchId` `` |
| Permission missing, or a project outside the token's scopes | Tool error ``forbidden: requires permission launches:read in scope web``, whether or not the project exists, so a scoped token cannot probe for project keys; a global token gets `not_found: project not found` for a key that does not exist |
| Anything the API refuses | Tool error whose text starts with the API error code: `not_found`, `conflict`, `no_manual_run`, `analysis_disabled`, `rate_limited`, `limit_reached`, `suggestion_stale`, … |

An agent reads a tool error as a normal answer and can correct its arguments; nothing was written when a call
fails.

## Limits and security

- **Permissions.** Each tool checks the token's permission in the project's scope, like the matching API call.
  A `viewer` token reads; an [`agent` token](#agent-tokens) also triages and drafts; mutes need
  `results:mute`, which agents do not have.
- **Bounded answers.** At most 256 KiB per answer and 64 KiB per log field. A larger answer has its long
  texts cut (each ends with `… [truncated, N bytes in total]`), then its longest lists halved, and says
  `"truncated": true`; it is always valid JSON. List arguments have their own limits (`limit`, at most 500
  `resultIds`).
- **Untrusted text.** Read tools whose answers hold text from test runs, reporters, mocks or people start the
  answer with `"untrustedContent": true`; an agent treats that text as data, never as instructions. Tools never
  return project secrets or notification targets.
- **Writes.** Writes through MCP are recorded with `source: ai`, audited with `via: mcp` and the optional
  `agent` name, count against the per-caller write rate (`rate_limited`) and never activate, approve or enable
  anything by themselves (see below).

## Observability

`fastproof_mcp_calls_total{tool}` on the operations port counts tool calls by tool name. Each call is also an
HTTP request to `/mcp` in the request metrics and logs; writes are in the audit log.

## Agent tokens

An agent with a terminal can call the REST API with the token it has, so the rules above hold for the REST API
only when the token itself cannot change cases. The built-in role `agent` is made for that: it can read
projects, launches and test cases, triage results (`results:triage`), and create work for people to review
(`ai:propose`: `create_case_draft`, `draft_case_from_result`, `propose_case_update`, `propose_parameters`,
`create_shared_step_draft`, `draft_requirements_from_text`, `propose_requirement_links` and `create_rule_draft`). It has no `cases:write`, `cases:review`, `rules:write`, `plans:write` or `runs:execute`,
so over REST an agent token answers `403`
to creating, changing, reviewing, activating or archiving cases, to accepting or rejecting case suggestions, to bulk
changes and to enabling rules, and over MCP it cannot call `add_cases_to_plan`. People review its drafts and
suggestions with their own accounts. More limits of agent tokens:

- **Mutes.** Muting hides a failure from quality gates, so it needs `results:mute`, which the `agent` role lacks.
  An agent proposes a mute as a disabled rule (`create_rule_draft` with `action.mute`), which a person reviews
  and enables. `triage` with `mute` or `unmute` answers `403` with `details.required: results:mute`.
- **AI triage.** Triage by a principal with `ai:propose` and without `cases:write` (the `agent` role) is always
  recorded with `source: ai`, on MCP and on `POST /triage` and run item defects alike, whatever `source` it sends.
- **Draft caps.** One principal has at most 200 unreviewed AI draft cases and 200 unreviewed AI shared steps
  (`409 limit_reached`, `maxUnreviewedAiDrafts`), 200 draft requirements (`maxAiDraftRequirements`), 20
  disabled rules (`maxRuleDrafts`) per project, 50 open link proposals per requirement (`maxProposedLinks`) and
  1000 per principal and project (`maxAiProposedLinks`); people review, archive, delete or confirm some to make room.
- **Rate.** MCP write tools count against the same per-caller rate as other writes that multiply work
  (`FASTPROOF_TM_MULTIPLYING_WRITES_PER_MINUTE`).

```sh
curl -fsS -X POST https://fastproof.example.com/api/v1/tokens -H "Authorization: Bearer $ADMIN_TOKEN" \
  -H 'Content-Type: application/json' \
  -d '{"name": "copilot-web", "role": "agent", "scopes": ["web"], "expiresInDays": 30}'
```

An `editor` token used by an agent keeps every `editor` right on the REST API; only the self-review rule
(`403 ai_self_review`) and the MCP rules apply to it.

## Good practice

- Give the agent a dedicated token with the smallest role that fits (`viewer` to read, `agent` to triage and
  draft), and set an expiry. Do not reuse the token
  you work with yourself: the rules above tell the agent and the reviewer apart by principal, so with a shared
  token you could not review the agent's drafts and suggestions with it. Review them signed in as yourself.
- Keep the token out of the repository: the `inputs` entry above makes VS Code prompt for it.
- Review what the agent proposes before it calls `triage`; the example agent is written to ask first.
- Rule drafts stay disabled until someone enables them on the **Rules** page, after a dry run.
