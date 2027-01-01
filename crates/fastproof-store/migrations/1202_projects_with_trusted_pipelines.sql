-- When a caller with cases:sync first reported a launch of a pipeline into the project: from then
-- on only such launches speak for its protected branches.
alter table projects add column if not exists trusted_pipeline_at timestamptz;

update projects p set trusted_pipeline_at = l.first
from (select project_id, min(created_at) as first from launches
      where created_by_can_sync and not debug and test_plan_id is null group by project_id) l
where l.project_id = p.id and p.trusted_pipeline_at is null;
