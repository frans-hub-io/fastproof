//! Quality gates: evaluated when a launch is finished (and its uploads are processed) and on
//! demand by `GET .../launches/{id}/gate`.

use std::collections::BTreeMap;
use std::time::Duration;

use chrono::{DateTime, Utc};
use fastproof_store::analysis::types::{GateSimulation, GateSimulationItem};
use fastproof_store::integrations::GateCounts;
use fastproof_store::{Launch, Project};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use super::settings::{Gate, GateRule, Metric, matches_any};
use crate::state::AppState;

/// Names of new failures kept for summaries.
pub const NEW_FAILURE_SAMPLE: i64 = 10;

/// What a gate rule is computed from.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Facts {
    pub counts: GateCounts,
    pub duration_s: Option<f64>,
    /// Unique errors of the launch that are new on its own branch; filled only when a rule
    /// needs it (`newErrors` without a baseline).
    pub new_errors: Option<i64>,
}

impl Facts {
    pub fn of(counts: GateCounts, launch: &Launch) -> Self {
        Self {
            counts,
            duration_s: launch.duration_ms.map(|d| d as f64 / 1000.0),
            new_errors: None,
        }
    }

    /// Percent of passed among executed results, `None` without executed results.
    pub fn pass_rate(&self) -> Option<f64> {
        let executed = self.counts.total - self.counts.skipped;
        (executed > 0).then(|| self.counts.passed as f64 * 100.0 / executed as f64)
    }

    fn value(&self, m: Metric) -> Option<f64> {
        match m {
            Metric::Failed => Some(self.counts.failed as f64),
            Metric::Broken => Some(self.counts.broken as f64),
            Metric::Flaky => Some(self.counts.flaky as f64),
            Metric::PassRate => self.pass_rate(),
            Metric::Duration => self.duration_s,
            Metric::NewFailures => None,
            Metric::NewErrors => self.new_errors.map(|n| n as f64),
            Metric::ToInvestigate => Some(self.counts.to_investigate as f64),
            Metric::Total => Some((self.counts.total - self.counts.skipped) as f64),
        }
    }
}

/// A comparison launch and what the evaluated launch looks like against it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Baseline {
    /// The baseline launch, `None` when the branch has no finished launch.
    pub launch_id: Option<Uuid>,
    pub facts: Option<Facts>,
    /// New failures of the evaluated launch against this baseline.
    pub new_failures: i64,
    /// Unique errors of the evaluated launch that are new on this baseline branch; filled only
    /// for baselines a `newErrors` rule names.
    pub new_errors: Option<i64>,
    /// What to tell people about the choice of the baseline launch.
    pub note: Option<String>,
}

/// Outcome of one rule.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RuleResult {
    pub gate: String,
    pub rule: GateRule,
    /// The measured value (a difference to the baseline for metrics other than
    /// `newFailures` when the rule has a baseline); `null` when it cannot be measured.
    pub actual: Option<f64>,
    /// The rule's value.
    pub expected: f64,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_launch_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// `passed`, `failed` or `pending`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum GateStatus {
    Passed,
    Failed,
    Pending,
}

impl GateStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            GateStatus::Passed => "passed",
            GateStatus::Failed => "failed",
            GateStatus::Pending => "pending",
        }
    }
}

/// The gate result of a launch: `pending` while the launch runs or uploads are processed,
/// otherwise `failed` when a rule of an enabled gate that applies to the branch does not hold.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GateReport {
    pub status: GateStatus,
    pub results: Vec<RuleResult>,
    pub launch_id: Uuid,
    pub evaluated_at: DateTime<Utc>,
}

/// The gates that apply to a branch.
pub fn applicable<'a>(gates: &'a [Gate], branch: Option<&str>) -> Vec<&'a Gate> {
    gates
        .iter()
        .filter(|g| g.enabled && matches_any(&g.branches, branch))
        .collect()
}

/// Evaluates gates. `previous` is the default comparison for `newFailures` (the newest
/// earlier launch of the same branch); `baselines` holds the named baseline branches.
pub fn evaluate(
    gates: &[&Gate],
    pending: bool,
    current: &Facts,
    previous: &Baseline,
    baselines: &BTreeMap<String, Baseline>,
) -> (GateStatus, Vec<RuleResult>) {
    let mut results = Vec::new();
    for g in gates {
        for r in &g.rules {
            let base = match &r.baseline {
                Some(b) => baselines.get(b).cloned().unwrap_or_default(),
                None => previous.clone(),
            };
            let mut note = (r.baseline.is_some() || r.metric == Metric::NewFailures)
                .then(|| base.note.clone())
                .flatten();
            let actual = match (r.metric, &r.baseline) {
                (Metric::NewFailures, _) => {
                    if base.launch_id.is_none() {
                        note = Some("no baseline launch: every failure is new".to_string());
                    }
                    Some(base.new_failures as f64)
                }
                (Metric::NewErrors, Some(_)) => base.new_errors.map(|n| n as f64),
                (m, None) => current.value(m),
                (m, Some(_)) => match (&base.facts, current.value(m)) {
                    (Some(bf), Some(c)) => bf.value(m).map(|b| c - b),
                    _ => None,
                },
            };
            let ok = match actual {
                Some(a) => r.op.holds(a, r.value),
                None if r.baseline.is_some() && r.metric != Metric::NewFailures => {
                    note = Some("no baseline launch to compare with".to_string());
                    true
                }
                None => {
                    note = Some(match r.metric {
                        Metric::PassRate => "no executed results".to_string(),
                        _ => "not measured".to_string(),
                    });
                    false
                }
            };
            results.push(RuleResult {
                gate: g.name.clone(),
                rule: r.clone(),
                actual: actual.map(|a| (a * 1000.0).round() / 1000.0),
                expected: r.value,
                ok,
                baseline_launch_id: base.launch_id,
                note,
            });
        }
    }
    let status = if pending {
        GateStatus::Pending
    } else if results.iter().all(|r| r.ok) {
        GateStatus::Passed
    } else {
        GateStatus::Failed
    };
    (status, results)
}

/// How long a finished launch waits at most for each of its pending sources.
#[derive(Clone, Copy, Debug)]
pub struct Waits {
    /// ReportPortal agents ([`crate::rp::RpConfig::settle_bound`]).
    pub rp: Duration,
    /// The Kafka writer, after the last accepted result (`FASTPROOF_KAFKA_WRITER_WAIT_SECONDS`).
    pub writer: Duration,
}

impl Waits {
    pub fn of(cfg: &crate::Config) -> Self {
        Self {
            rp: cfg.rp.settle_bound(),
            writer: cfg.writer_wait(),
        }
    }
}

/// A launch is pending while it runs, has uploads that are not processed, or (finished) has
/// results still on their way: of ReportPortal agents that reported into it ([`rp_settling`]),
/// or accepted in Kafka mode and not stored by the writer yet ([`writer_pending`]). These are
/// the sources every consumer of a finished launch waits for: the gate API and
/// `fastproof gate --wait`, the dispatcher (stored verdict, notifications, VCS), and, through
/// the same conditions in the store, the analysis claim and merges (`launch_busy`).
pub fn is_pending(l: &Launch, waits: Waits) -> bool {
    l.status == "running"
        || l.uploads.queued + l.uploads.processing > 0
        || rp_settling(l, waits.rp)
        || writer_pending(l, waits.writer)
}

/// Whether results of the launch accepted in Kafka mode wait for the writer: a partition holds
/// some that are not stored yet, and the last of them was accepted less than `bound` ago (a
/// writer that never catches up, or a topic created again, cannot hold the launch longer).
pub fn writer_pending(l: &Launch, bound: Duration) -> bool {
    l.writer_pending > 0 && l.writer_activity_at.is_some_and(|at| within(at, bound))
}

/// Whether a finished launch still has accepted results the writer did not store within the
/// bound: its gate is evaluated without waiting for them any longer.
pub fn writer_overdue(l: &Launch, bound: Duration) -> bool {
    l.status != "running" && l.writer_pending > 0 && !writer_pending(l, bound)
}

/// Whether a finished launch still waits for results of ReportPortal agents: a joined
/// ReportPortal launch is not done, its last finish request or call is less than `bound`
/// ([`crate::rp::RpConfig::settle_bound`]) ago, and the launch finished less than
/// [`fastproof_store::rp::settle_cap`] ago (an agent that keeps calling cannot hold it longer).
pub fn rp_settling(l: &Launch, bound: Duration) -> bool {
    l.status != "running"
        && l.rp_settling > 0
        && l.rp_activity_at.is_some_and(|at| within(at, bound))
        && l.finished_at
            .is_none_or(|f| within(f, fastproof_store::rp::settle_cap(bound)))
}

/// Whether `at` + `d` is still ahead.
fn within(at: DateTime<Utc>, d: Duration) -> bool {
    chrono::Duration::from_std(d)
        .ok()
        .and_then(|d| at.checked_add_signed(d))
        .is_some_and(|end| end > Utc::now())
}

/// Whether a finished launch has joined ReportPortal launches that did not close within the
/// bound: its gate is evaluated without waiting for them any longer.
pub fn rp_overdue(l: &Launch, bound: Duration) -> bool {
    l.status != "running" && l.rp_settling > 0 && !rp_settling(l, bound)
}

pub fn branch_of(l: &Launch) -> Option<&str> {
    l.vcs.as_ref().and_then(|v| v.branch.as_deref())
}

pub fn env_of(l: &Launch) -> Option<&str> {
    l.environment.as_ref().and_then(|e| e.key.as_deref())
}

/// Everything integrations need to know about a finished launch.
#[derive(Clone, Debug)]
pub struct Evaluation {
    pub report: GateReport,
    pub facts: Facts,
    /// New failures against the previous launch of the same branch and environment.
    pub new_failures: i64,
    /// Up to [`NEW_FAILURE_SAMPLE`] new failures: result id and full name.
    pub new_failure_sample: Vec<(Uuid, String)>,
    pub previous_launch_id: Option<Uuid>,
}

/// The comparison of a launch with `branch`; `named`: a gate rule names it as its baseline.
async fn baseline_for(
    s: &AppState,
    project: &Project,
    launch: &Launch,
    branch: &str,
    sample: i64,
    named: bool,
    errors: bool,
) -> anyhow::Result<(Baseline, Vec<(Uuid, String)>)> {
    let c = s.store.comparison_launch(launch, branch, named).await?;
    let b = c.launch;
    let (n, names) = s.store.new_failures(launch, b.as_ref(), sample).await?;
    let facts = match &b {
        Some(bl) => Some(Facts::of(s.store.gate_counts(bl).await?, bl)),
        None => None,
    };
    let new_errors = if errors {
        Some(
            s.store
                .new_error_count(project.id, launch, Some(branch))
                .await?,
        )
    } else {
        None
    };
    Ok((
        Baseline {
            launch_id: b.map(|l| l.id),
            facts,
            new_failures: n,
            new_errors,
            note: c.skipped_untrusted.then(|| {
                "newer launches of the branch are not used: their tokens lack cases:sync"
                    .to_string()
            }),
        },
        names,
    ))
}

/// Evaluates the gates of a project for a launch.
pub async fn evaluate_launch(
    s: &AppState,
    project: &Project,
    launch: &Launch,
    gates: &[Gate],
) -> anyhow::Result<Evaluation> {
    let apply = applicable(gates, branch_of(launch));
    let counts = s.store.gate_counts(launch).await?;
    let waits = Waits::of(&s.cfg);
    let bound = waits.rp;
    // Logged and counted only in the hours after the finish: a row that never closes does
    // not make every later read of the gate log again.
    if rp_overdue(launch, bound)
        && launch
            .finished_at
            .is_some_and(|f| within(f, 2 * fastproof_store::rp::settle_cap(bound)))
    {
        tracing::warn!(project = %project.key, launch = %launch.id, launches = launch.rp_settling,
            "ReportPortal launches of a finished launch are not done past the settle bound; the gate is evaluated without them");
        metrics::counter!("fastproof_rp_settle_overdue_total").increment(1);
    }
    // Marks are counted for at most an hour after the last produce, so this logs for an hour
    // at most too.
    if writer_overdue(launch, waits.writer) {
        tracing::warn!(project = %project.key, launch = %launch.id, partitions = launch.writer_pending,
            "results of a finished launch accepted through Kafka are not stored past FASTPROOF_KAFKA_WRITER_WAIT_SECONDS; the gate is evaluated without them");
        metrics::counter!("fastproof_kafka_writer_wait_overdue_total").increment(1);
    }
    evaluate_with(
        s,
        project,
        launch,
        counts,
        &apply,
        is_pending(launch, waits),
    )
    .await
}

/// Evaluates the given gates (already filtered for the launch) over known result counts.
async fn evaluate_with(
    s: &AppState,
    project: &Project,
    launch: &Launch,
    counts: GateCounts,
    apply: &[&Gate],
    pending: bool,
) -> anyhow::Result<Evaluation> {
    let branch = branch_of(launch);
    let rules = || apply.iter().flat_map(|g| g.rules.iter());
    let mut facts = Facts::of(counts, launch);
    if rules().any(|r| r.metric == Metric::NewErrors && r.baseline.is_none()) {
        facts.new_errors = Some(s.store.new_error_count(project.id, launch, None).await?);
    }
    let (previous, names) = match branch {
        Some(b) => baseline_for(s, project, launch, b, NEW_FAILURE_SAMPLE, false, false).await?,
        None => {
            let (n, names) = s
                .store
                .new_failures(launch, None, NEW_FAILURE_SAMPLE)
                .await?;
            (
                Baseline {
                    launch_id: None,
                    facts: None,
                    new_failures: n,
                    new_errors: None,
                    note: None,
                },
                names,
            )
        }
    };
    let mut baselines = BTreeMap::new();
    for g in apply {
        for r in &g.rules {
            if let Some(b) = &r.baseline
                && !baselines.contains_key(b)
            {
                let errors = rules().any(|x| {
                    x.metric == Metric::NewErrors && x.baseline.as_deref() == Some(b.as_str())
                });
                let (bl, _) = baseline_for(s, project, launch, b, 0, true, errors).await?;
                baselines.insert(b.clone(), bl);
            }
        }
    }
    let (status, results) = evaluate(apply, pending, &facts, &previous, &baselines);
    Ok(Evaluation {
        report: GateReport {
            status,
            results,
            launch_id: launch.id,
            evaluated_at: Utc::now(),
        },
        facts,
        new_failures: previous.new_failures,
        new_failure_sample: names,
        previous_launch_id: previous.launch_id,
    })
}

/// Most launches a simulation evaluates.
pub const MAX_SIMULATED_LAUNCHES: u32 = 200;

/// Default number of launches of a simulation.
pub const DEFAULT_SIMULATED_LAUNCHES: u32 = 50;

/// Wall time one simulation spends, at most. Each launch costs a few reads of whole launches
/// (its counts, its previous launch and each baseline, new failures and new errors against
/// them), so 200 large launches with five baselines can take far longer than a request should.
pub const SIMULATION_BUDGET: std::time::Duration = std::time::Duration::from_secs(20);

/// A simulation that did not finish within its budget.
#[derive(Debug)]
pub struct SimulationTooLong;

impl std::fmt::Display for SimulationTooLong {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the simulation took longer than {} s; simulate fewer launches or one branch",
            SIMULATION_BUDGET.as_secs()
        )
    }
}

impl std::error::Error for SimulationTooLong {}

/// Evaluates a draft gate on the newest finished launches of a project, from stored data
/// only (nothing is written). The gate is evaluated whether or not it is enabled; launches on
/// branches its `branches` do not match, with unprocessed uploads, or whose results are gone
/// are counted as skipped.
pub async fn simulate(
    s: &AppState,
    project: &Project,
    gate: &Gate,
    launches: u32,
    branch: Option<&str>,
) -> anyhow::Result<GateSimulation> {
    simulate_within(s, project, gate, launches, branch, SIMULATION_BUDGET).await
}

/// [`simulate`] within `budget` of wall time: past it, the simulation stops with
/// [`SimulationTooLong`] (checked before each launch).
pub async fn simulate_within(
    s: &AppState,
    project: &Project,
    gate: &Gate,
    launches: u32,
    branch: Option<&str>,
    budget: std::time::Duration,
) -> anyhow::Result<GateSimulation> {
    let started = std::time::Instant::now();
    let inputs = s
        .store
        .simulation_inputs(project.id, branch, i64::from(launches))
        .await?;
    let mut sim = GateSimulation {
        evaluated: 0,
        failed: 0,
        skipped: 0,
        items: Vec::new(),
    };
    for input in inputs {
        if started.elapsed() >= budget {
            return Err(SimulationTooLong.into());
        }
        let l = &input.launch;
        let Some(counts) = input.counts else {
            sim.skipped += 1;
            continue;
        };
        if !matches_any(&gate.branches, branch_of(l)) || is_pending(l, Waits::of(&s.cfg)) {
            sim.skipped += 1;
            continue;
        }
        let ev = evaluate_with(s, project, l, counts, &[gate], false).await?;
        sim.evaluated += 1;
        if ev.report.status == GateStatus::Failed {
            sim.failed += 1;
        }
        sim.items.push(GateSimulationItem {
            launch_id: l.id,
            launch_number: l.number,
            branch: branch_of(l).map(str::to_string),
            created_at: l.created_at,
            status: ev.report.status.as_str().to_string(),
            results: ev
                .report
                .results
                .iter()
                .map(serde_json::to_value)
                .collect::<Result<_, _>>()?,
        });
    }
    Ok(sim)
}

#[cfg(test)]
mod tests {
    use super::super::settings::Op;
    use super::*;

    fn counts(total: i64, passed: i64, failed: i64, broken: i64, skipped: i64) -> GateCounts {
        GateCounts {
            total,
            passed,
            failed,
            broken,
            skipped,
            flaky: 1,
            to_investigate: failed + broken,
        }
    }

    fn rule(metric: Metric, op: Op, value: f64, baseline: Option<&str>) -> GateRule {
        GateRule {
            metric,
            op,
            value,
            baseline: baseline.map(str::to_string),
        }
    }

    fn gate(rules: Vec<GateRule>) -> Gate {
        Gate {
            name: "g".into(),
            enabled: true,
            branches: None,
            rules,
        }
    }

    #[test]
    fn math() {
        let cur = Facts {
            counts: counts(100, 90, 4, 1, 5),
            duration_s: Some(120.0),
            new_errors: None,
        };
        assert!((cur.pass_rate().unwrap() - 94.736).abs() < 0.01);
        let prev = Baseline {
            launch_id: Some(Uuid::nil()),
            facts: Some(Facts {
                counts: counts(100, 95, 0, 0, 5),
                duration_s: Some(100.0),
                new_errors: None,
            }),
            new_failures: 3,
            new_errors: None,
            note: None,
        };
        let mut bl = BTreeMap::new();
        bl.insert("main".to_string(), prev.clone());
        let g = gate(vec![
            rule(Metric::Failed, Op::Lte, 4.0, None),
            rule(Metric::Broken, Op::Lt, 1.0, None),
            rule(Metric::PassRate, Op::Gte, 94.0, None),
            rule(Metric::NewFailures, Op::Lte, 3.0, None),
            rule(Metric::Duration, Op::Lte, 30.0, Some("main")),
            rule(Metric::PassRate, Op::Gte, -6.0, Some("main")),
            rule(Metric::Flaky, Op::Gt, 0.0, None),
        ]);
        let (st, res) = evaluate(&[&g], false, &cur, &prev, &bl);
        let oks: Vec<bool> = res.iter().map(|r| r.ok).collect();
        assert_eq!(oks, vec![true, false, true, true, true, true, true]);
        assert_eq!(st, GateStatus::Failed);
        assert_eq!(res[4].actual, Some(20.0));
        assert_eq!(res[5].actual, Some(-5.263));
        assert_eq!(res[4].baseline_launch_id, Some(Uuid::nil()));

        let (st, _) = evaluate(&[&g], true, &cur, &prev, &bl);
        assert_eq!(st, GateStatus::Pending);
        let (st, res) = evaluate(&[], false, &cur, &prev, &bl);
        assert_eq!((st, res.len()), (GateStatus::Passed, 0));
    }

    #[test]
    fn missing_data() {
        let empty = Facts {
            counts: counts(3, 0, 0, 0, 3),
            duration_s: None,
            new_errors: None,
        };
        let none = Baseline::default();
        let g = gate(vec![
            rule(Metric::PassRate, Op::Gte, 90.0, None),
            rule(Metric::Failed, Op::Lte, 0.0, Some("main")),
            rule(Metric::NewFailures, Op::Lte, 0.0, Some("main")),
        ]);
        let (st, res) = evaluate(&[&g], false, &empty, &none, &BTreeMap::new());
        assert_eq!(st, GateStatus::Failed);
        assert!(!res[0].ok && res[0].actual.is_none());
        assert!(res[1].ok && res[1].note.is_some());
        assert!(res[2].ok && res[2].note.as_deref().unwrap().contains("every failure"));
    }

    #[test]
    fn analysis_metrics() {
        let mut cur = Facts {
            counts: GateCounts {
                total: 20,
                passed: 10,
                failed: 4,
                broken: 1,
                skipped: 5,
                flaky: 0,
                to_investigate: 3,
            },
            duration_s: None,
            new_errors: Some(2),
        };
        let none = Baseline::default();
        let main = Baseline {
            launch_id: Some(Uuid::nil()),
            facts: Some(Facts {
                counts: GateCounts {
                    total: 12,
                    skipped: 2,
                    to_investigate: 1,
                    ..Default::default()
                },
                ..Default::default()
            }),
            new_failures: 0,
            new_errors: Some(7),
            note: None,
        };
        let mut bl = BTreeMap::new();
        bl.insert("main".to_string(), main);
        let g = gate(vec![
            rule(Metric::NewErrors, Op::Lte, 2.0, None),
            rule(Metric::NewErrors, Op::Lt, 7.0, Some("main")),
            rule(Metric::ToInvestigate, Op::Lte, 3.0, None),
            rule(Metric::ToInvestigate, Op::Lte, 2.0, Some("main")),
            rule(Metric::Total, Op::Gte, 15.0, None),
            rule(Metric::Total, Op::Gte, 5.0, Some("main")),
        ]);
        let (st, res) = evaluate(&[&g], false, &cur, &none, &bl);
        let actual: Vec<Option<f64>> = res.iter().map(|r| r.actual).collect();
        assert_eq!(
            actual,
            vec![
                Some(2.0),
                Some(7.0),
                Some(3.0),
                Some(2.0),
                Some(15.0),
                Some(5.0)
            ]
        );
        let oks: Vec<bool> = res.iter().map(|r| r.ok).collect();
        assert_eq!(oks, vec![true, false, true, true, true, true]);
        assert_eq!(st, GateStatus::Failed);

        cur.new_errors = None;
        let (st, res) = evaluate(&[&g], false, &cur, &none, &bl);
        assert!(!res[0].ok && res[0].actual.is_none());
        assert_eq!(st, GateStatus::Failed);
    }

    #[test]
    fn branch_filter() {
        let mut g1 = gate(vec![rule(Metric::Failed, Op::Lte, 0.0, None)]);
        g1.branches = Some(vec!["release/*".into()]);
        let mut g2 = g1.clone();
        g2.branches = None;
        g2.enabled = false;
        let gs = vec![g1, g2];
        assert_eq!(applicable(&gs, Some("release/2")).len(), 1);
        assert_eq!(applicable(&gs, Some("main")).len(), 0);
        assert_eq!(applicable(&gs, None).len(), 0);
    }
}
